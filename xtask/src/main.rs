//! `cargo xtask web` compiles the web version to WebAssembly and puts the finished page into `target/web`.
//! See `docs/web.md`.

use anyhow::{ensure, Context, Result};
use flate2::{write::GzEncoder, Compression};
use std::hash::{DefaultHasher, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const USAGE: &str = "Usage: cargo xtask web [--dev] [--stars <folder>]

  --stars <folder>  Where `star-map --export-web` has put the start files. Default: data/web
  --dev             Compile faster, for tests. The page is larger and slower";

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize()?;
    let (mut dev, mut stars) = (false, root.join("data").join("web"));
    let mut args = env::args().skip(1);
    let is_web = args.next().as_deref() == Some("web");
    while let Some(arg) = args.next() {
        match (arg.as_str(), is_web) {
            ("--dev", true) => dev = true,
            ("--stars", true) => stars = PathBuf::from(args.next().context(USAGE)?),
            _ => anyhow::bail!(USAGE),
        }
    }
    ensure!(is_web, USAGE);
    build_web(&root, dev, &stars)
}

fn build_web(root: &Path, dev: bool, stars: &Path) -> Result<()> {
    ensure!(
        stars.join("cubes.bin").is_file(),
        "The start files are not in {}. Make them with: star-map --export-web <packed files> {0}",
        stars.display()
    );
    let (profile, profile_dir) = if dev { ("dev", "debug") } else { ("web", "web") };
    let target = env::var("CARGO_TARGET_DIR").map_or(root.join("target"), Into::into);
    let status = Command::new(env!("CARGO"))
        .current_dir(root)
        .args(["build", "-p", "roman-star-map", "--target", "wasm32-unknown-unknown", "--profile", profile])
        .status()?;
    ensure!(
        status.success(),
        "Compiling failed. Is the target installed? rustup target add wasm32-unknown-unknown"
    );

    let out = target.join("web");
    // Start from an empty directory, so that nothing old is served.
    if out.exists() {
        fs::remove_dir_all(&out)?;
    }
    let program = out.join("program");
    fs::create_dir_all(&program)?;
    let wasm = target.join("wasm32-unknown-unknown").join(profile_dir).join("roman-star-map.wasm");
    wasm_bindgen_cli_support::Bindgen::new()
        .input_path(&wasm)
        .out_name("star-map")
        .web(true)?
        .typescript(false)
        .generate(&program)
        .with_context(|| format!("wasm-bindgen failed on {}", wasm.display()))?;
    compress(&program.join("star-map_bg.wasm"))?;
    fs::copy(root.join("web").join("worker.js"), program.join("worker.js"))?;

    let start_files = out.join("stars");
    fs::create_dir_all(&start_files)?;
    for entry in fs::read_dir(stars)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "bin") {
            fs::copy(&path, start_files.join(path.file_name().unwrap()))?;
        }
    }

    let mut page = fs::read_to_string(root.join("web").join("index.html"))?;
    // The comment at the top is about the source of the page.
    if let (Some(start), Some(end)) = (page.find("<!-- "), page.find("-->\n")) {
        page.replace_range(start..end + 4, "");
    }
    for (placeholder, folder) in [("PROGRAM", program), ("STARS", start_files)] {
        page = page.replace(placeholder, &rename_by_contents(&folder)?);
    }
    fs::write(out.join("index.html"), page)?;
    println!("Wrote {}", out.display());
    Ok(())
}

fn compress(file: &Path) -> Result<()> {
    let data = fs::read(file)?;
    let mut out = GzEncoder::new(Vec::new(), Compression::best());
    out.write_all(&data)?;
    fs::write(file.with_extension("wasm.gz"), out.finish()?)?;
    Ok(fs::remove_file(file)?)
}

/// Add a checksum of its files to the name of a folder. Returns the new name.
fn rename_by_contents(folder: &Path) -> Result<String> {
    let mut files: Vec<PathBuf> =
        fs::read_dir(folder)?.map(|e| Ok(e?.path())).collect::<Result<_>>()?;
    files.sort();
    let mut hasher = DefaultHasher::new();
    let mut lines = Vec::new();
    for file in &files {
        let (name, data) = (file.file_name().unwrap().to_string_lossy(), fs::read(file)?);
        hasher.write(name.as_bytes());
        hasher.write(&data);
        lines.push(format!("  {name}: {} KB", data.len().div_ceil(1024)));
    }
    let name = format!("{}-{:016x}", folder.file_name().unwrap().to_string_lossy(), hasher.finish());
    fs::rename(folder, folder.with_file_name(&name))?;
    println!("{name}\n{}", lines.join("\n"));
    Ok(name)
}
