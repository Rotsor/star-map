"""Translated names of stars and places from Wikidata, for `src/i18n/names.tsv`.

    python tools/star-names/translate.py <folder for downloads> <names.tsv of build.py>

Only names in words are asked for. `src/star_names.rs` makes those of a letter or a number and a constellation by itself.
Nothing is made up: without a translation that looks like one, the field stays empty, and the map shows the English name.
"""
import difflib
import json
import math
import re
import sys
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

LANGS = ["zh", "es", "fr", "pt", "ru", "uk", "ky"]
CHINESE = ["zh-hans", "zh-cn", "zh"]
AGENT = {"User-Agent": "star-names-translate/1.0"}
AT_ONCE = 60
# How far something in Wikidata may be from the star or place with the same name.
STAR_DEG, PLACE_DEG = 0.1, 1.0
CYRILLIC = dict(p.split("=") for p in (
    "а=a б=b в=v г=g ґ=g д=d е=e є=e ж=zh з=z и=i і=i ї=i й=i к=k л=l м=m н=n о=o п=p р=r с=s т=t у=u ф=f х=h ц=c ч=ch "
    "ш=sh щ=sh ъ= ы=i ь= э=e ю=iu я=ia ё=e").split(" "))

# Texts in another language than Wikidata says.
WRONG_LANGUAGE = re.compile(r"\b(NAME|Cluster|Gwiazda|Dumbell|SNR)\b")
# Wrong in Wikidata, or well known but not in it. Empty where there is none.
FIXED = {
    "Mintaka": {"zh": "参宿三"}, "Alnasl": {"zh": "箕宿一"}, "Denebola": {"zh": "五帝座一"},
    "Albireo": {"zh": "辇道增七", "ru": "Альбирео"}, "Rasalhague": {"zh": "候"}, "Cor Caroli": {"ru": "Сердце Карла"},
    "Polaris": {"es": "Estrella Polar", "fr": "Étoile polaire", "pt": "Estrela Polar", "ru": "Полярная звезда"},
    "Omega Centauri": {"zh": "半人马座ω", "uk": "Омега Центавра"}, "Wild Duck Cluster": {"zh": "野鸭星团"},
    "California Nebula": {"zh": "加州星云"}, "Omega Nebula": {"zh": "欧米茄星云"}, "Vela Supernova Remnant": {"fr": ""},
}


def fetch(url, data=None):
    for attempt in range(5):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, data, AGENT), timeout=60) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            if e.code not in (429, 502, 503, 504) or attempt == 4:
                raise
            time.sleep(min(30, int(e.headers.get("Retry-After") or 5)))


def ask(names):
    """All that Wikidata has under these names: (name, item, kind, language, text)."""
    values = " ".join(f"{json.dumps(n, ensure_ascii=False)}@{l}" for n in names for l in ("en", "mul"))
    langs = ",".join(f"'{l}'" for l in LANGS + CHINESE[:2] + ["mul"])
    query = f"""SELECT DISTINCT ?n ?i ?k ?v WHERE {{
      VALUES ?n {{ {values} }}
      ?i rdfs:label|skos:altLabel ?n . ?i wdt:P3083 [] .
      {{ ?i rdfs:label ?v . BIND('label' AS ?k) FILTER(LANG(?v) IN ({langs})) }}
      UNION {{ ?i skos:altLabel ?v . BIND('alias' AS ?k) FILTER(LANG(?v) IN ({langs})) }}
      UNION {{ ?i wdt:P6257 ?v . BIND('ra' AS ?k) }} UNION {{ ?i wdt:P6258 ?v . BIND('dec' AS ?k) }} }}"""
    data = urllib.parse.urlencode({"query": query, "format": "json"}).encode()
    rows = fetch("https://query.wikidata.org/sparql", data)["results"]["bindings"]
    return [[r["n"]["value"], r["i"]["value"], r["k"]["value"], r["v"].get("xml:lang", ""), r["v"]["value"]] for r in rows]


def simplified(texts):
    """Traditional Chinese in simplified characters, as Wikipedia converts it."""
    data = {"action": "parse", "format": "json", "contentmodel": "wikitext", "prop": "text", "variant": "zh-cn",
            "disablelimitreport": 1, "text": "".join(f"<p>@{t}@</p>" for t in texts)}
    html = fetch("https://zh.wikipedia.org/w/api.php", urllib.parse.urlencode(data).encode())["parse"]["text"]["*"]
    out = re.findall(r"@([^@<]*)@", html)
    assert len(out) == len(texts), f"{len(out)} of {len(texts)}"
    return dict(zip(texts, out))


def ascii_of(text):
    text = "".join(CYRILLIC.get(c, c) for c in text.lower())
    return "".join(c for c in unicodedata.normalize("NFD", text) if c.isascii() and c.isalpha())


def likeness(a, b):
    return difflib.SequenceMatcher(None, ascii_of(a), ascii_of(b)).ratio()


def is_words(text, lang):
    """Not a number of a catalog, a Greek letter, or a text in another script."""
    if re.search(r"[\d(),:/α-ωΑ-Ω]", text) or WRONG_LANGUAGE.search(text) or len(text) > 45:
        return False
    if lang == "zh":
        return bool(re.fullmatch(r"[\u4e00-\u9fff·]+", text))
    letters = [c for c in text if c.isalpha()]
    script = "CYRILLIC" if lang in ("ru", "uk", "ky") else "LATIN"
    return bool(letters) and all(unicodedata.name(c).startswith(script) for c in letters)


GREEK = re.compile(r"(alpha|alfa|b[eê]ta|gamm?a|delta|[eé]psilon|d?z[eê]ta|[eê]ta|th?[eê]ta|iota|k?c?appa|lamb?da|mu|nu|xi|"
                   r"omicron|pi|rh?[oô]|sigma|tau|[uy]psilon|phi|chi|psi|om[eé]ga|альфа|бета|гамма|дельта|[эе]псилон|дзета|"
                   r"зета|[эе]та|тета|йота|каппа|лямбда|мю|ню|кс[иі]|ом[иі]крон|п[иі]|ро|сигма|тау|[иі]псилон|ф[иі]|х[иі]|пс[иі]|"
                   r"омега)\W", re.I)


def choose(name, found, lang, is_star):
    """The name in this language, or an empty text."""
    kinds = CHINESE if lang == "zh" else [lang]
    texts = [v for k in ("label", "alias") for l in kinds for kind, vl, v in found if kind == k and vl == l]
    texts = [t.strip() for t in texts]
    texts = [t for t in texts if is_words(t, lang)]
    if is_star:
        texts = [t for t in texts if not GREEK.match(t + " ")]
        if lang == "zh":
            # A constellation and a letter, or the name of a planet's host.
            texts = [t for t in texts if "座" not in t]
        else:
            # Others are names from another tradition, such as Duhr for Zosma.
            texts = [t for t in texts if likeness(name, t) >= 0.6]
            texts.sort(key=lambda t: -likeness(name, t))
    if not texts:
        return ""
    return texts[0][0].upper() + texts[0][1:]


def away(a, b):
    (ra, dec), (ra2, dec2) = a, b
    d_ra = (ra - ra2 + 180) % 360 - 180
    return math.hypot(d_ra * math.cos(math.radians(dec)), dec - dec2)


def main():
    folder, names_file = Path(sys.argv[1]), Path(sys.argv[2])
    folder.mkdir(parents=True, exist_ok=True)
    root = Path(__file__).resolve().parents[2]
    stars, places = {}, {}
    for line in names_file.read_text(encoding="utf8").splitlines():
        key, names = line.split("\t")[:2]
        for name in names.split("|"):
            if name[:1] in ("a", "d") and not re.search(r"\d", name):
                stars.setdefault(name[1:], None)
                if key[0] == "P":
                    ra, dec = key[1:].split(" ")[:2]
                    stars[name[1:]] = (float(ra), float(dec))
    for line in (root / "src/places.tsv").read_text(encoding="utf8").splitlines():
        f = line.split("\t")
        if f[0] in "OGNX":
            words = re.sub(r"\s*\(.*?\)", "", f[1])
            if not re.search(r"\d", words):
                places[words] = (f[1], (float(f[3]), float(f[4])))

    cache = folder / "wikidata.json"
    rows = json.loads(cache.read_text(encoding="utf8")) if cache.exists() else {}
    names = [n for n in sorted({*stars, *places}) if n not in rows]
    for i in range(0, len(names), AT_ONCE):
        part = names[i:i + AT_ONCE]
        rows.update({n: [] for n in part})
        for name, *rest in ask(part):
            rows[name].append(rest)
        cache.write_text(json.dumps(rows, ensure_ascii=False), encoding="utf8")
        print(f"asked for {min(i + AT_ONCE, len(names))} of {len(names)}", flush=True)
        time.sleep(1)

    out, unsure = {}, []
    for is_star, wanted in ((True, stars), (False, places)):
        for name in wanted:
            items = {}
            for item, kind, lang, text in rows[name]:
                items.setdefault(item, []).append((kind, lang, text))
            place, limit = (stars[name], STAR_DEG) if is_star else (places[name][1], PLACE_DEG)
            def distance(found):
                at = [next((float(v) for k, _, v in found if k == c), None) for c in ("ra", "dec")]
                return None if place is None or None in at else away(place, at)
            near = [(d if (d := distance(f)) is not None else limit, f) for f in items.values()]
            near = sorted((n for n in near if n[0] <= limit), key=lambda n: (n[0], -len(n[1])))
            if items and not near:
                unsure.append(name)
            if not near:
                continue
            row = [choose(name, near[0][1], lang, is_star) for lang in LANGS]
            key = name if is_star else places[name][0]
            suffix = key[len(name):]
            out.setdefault(key, [r and r + suffix for r in row])
        if is_star:
            continue
        # The star in a nebula can have its name.
        for name in set(stars) & set(places):
            key = places[name][0]
            suffix = key[len(name):]
            out[name] = [r.removesuffix(suffix) for r in out.get(key, [""] * len(LANGS))]
    chinese = sorted({r[0] for r in out.values() if r[0]})
    to_simple = {}
    for i in range(0, len(chinese), 200):
        to_simple.update(simplified(chinese[i:i + 200]))
    lines = []
    for name, row in sorted(out.items()):
        chinese = to_simple.get(row[0], "")
        # Characters that no usual font has.
        chinese = chinese if all(ord(c) < 0x10000 for c in chinese) else ""
        words = re.sub(r"\s*\(.*?\)", "", name)
        suffix = name[len(words):]
        fixed = {lang: text and text + suffix for lang, text in FIXED.get(words, {}).items()}
        row = [fixed.get(lang, text) for lang, text in zip(LANGS, [chinese, *row[1:]])]
        row = [row[0], *("" if r == name else r for r in row[1:])]
        if any(row):
            lines.append("\t".join([name, *row]))
    (root / "src/i18n/names.tsv").write_text("\n".join(lines) + "\n", encoding="utf8", newline="\n")
    print(f"{len(lines)} of {len(stars)} stars and {len(places)} places have a translation:")
    print({lang: sum(1 for l in lines if l.split("\t")[i + 1]) for i, lang in enumerate(LANGS)})
    print("something else has the same name:", ", ".join(unsure))


if __name__ == "__main__":
    main()
