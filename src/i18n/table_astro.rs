//! Translations for the 18 constellations, 24 curated 3D landmarks, and featured bright stars.
//! Order of each row: [zh, es, fr, pt, ru, uk, ky].

use super::Entry;

pub const ENTRIES: &[Entry] = &[
    // 18 Constellations
    ("Orion", ["猎户座", "Orión", "Orion", "Órion", "Орион", "Оріон", "Орион"]),
    ("Scorpius", ["天蝎座", "Escorpio", "Scorpion", "Escorpião", "Скорпион", "Скорпіон", "Чаян"]),
    ("Ursa Major", ["大熊座", "Osa Mayor", "Grande Ourse", "Ursa Maior", "Большая Медведица", "Велика Ведмедиця", "Жетиген"]),
    ("Ursa Minor", ["小熊座", "Osa Menor", "Petite Ourse", "Ursa Menor", "Малая Медведица", "Мала Ведмедиця", "Кичи Жетиген"]),
    ("Cassiopeia", ["仙后座", "Casiopea", "Cassiopée", "Cassiopeia", "Кассиопея", "Кассіопея", "Кассиопея"]),
    ("Cygnus", ["天鹅座", "Cisne", "Cygne", "Cisne", "Лебедь", "Лебідь", "Ак куу"]),
    ("Crux", ["南十字座", "Cruz del Sur", "Croix du Sud", "Cruzeiro do Sul", "Южный Крест", "Південний Хрест", "Түштүк Крест"]),
    ("Canis Major", ["大犬座", "Can Mayor", "Grand Chien", "Cão Maior", "Большой Пёс", "Великий Пес", "Чоң Ит"]),
    ("Taurus", ["金牛座", "Tauro", "Taureau", "Touro", "Телец", "Тілець", "Букачар"]),
    ("Lyra", ["天琴座", "Lira", "Lyre", "Lira", "Лира", "Ліра", "Лира"]),
    ("Aquila", ["天鹰座", "Águila", "Aigle", "Águia", "Орёл", "Орел", "Бүркүт"]),
    ("Leo", ["狮子座", "Leo", "Lion", "Leão", "Лев", "Лев", "Арстан"]),
    ("Gemini", ["双子座", "Géminis", "Gémeaux", "Gêmeos", "Близнецы", "Близнюки", "Эгиздер"]),
    ("Sagittarius", ["人马座", "Sagitario", "Sagittaire", "Sagitário", "Стрелец", "Стрілець", "Жаачы"]),
    ("Centaurus", ["半人马座", "Centauro", "Centaure", "Centauro", "Центавр", "Центавр", "Центавр"]),
    ("Pegasus", ["飞马座", "Pegaso", "Pégase", "Pégaso", "Пегас", "Пегас", "Пегас"]),
    ("Perseus", ["英仙座", "Perseo", "Persée", "Perseu", "Персей", "Персей", "Персей"]),
    ("Carina", ["船底座", "Quilla", "Carène", "Quilha", "Киль", "Кіль", "Киль"]),

    // The other constellations
    ("Andromeda", ["仙女座", "Andrómeda", "Andromède", "Andrômeda", "Андромеда", "Андромеда", "Андромеда"]),
    ("Antlia", ["唧筒座", "Máquina Neumática", "Machine pneumatique", "Máquina Pneumática", "Насос", "Насос", "Насос"]),
    ("Apus", ["天燕座", "Ave del Paraíso", "Oiseau de paradis", "Ave-do-paraíso", "Райская Птица", "Райський Птах", "Бейиш кушу"]),
    ("Aquarius", ["宝瓶座", "Acuario", "Verseau", "Aquário", "Водолей", "Водолій", "Суу куяр"]),
    ("Ara", ["天坛座", "Altar", "Autel", "Altar", "Жертвенник", "Жертовник", "Жертвенник"]),
    ("Aries", ["白羊座", "Aries", "Bélier", "Áries", "Овен", "Овен", "Кочкор"]),
    ("Auriga", ["御夫座", "Auriga", "Cocher", "Cocheiro", "Возничий", "Візничий", "Возничий"]),
    ("Boötes", ["牧夫座", "Boyero", "Bouvier", "Boieiro", "Волопас", "Волопас", "Волопас"]),
    ("Caelum", ["雕具座", "Cincel", "Burin", "Buril", "Резец", "Різець", "Резец"]),
    ("Camelopardalis", ["鹿豹座", "Jirafa", "Girafe", "Girafa", "Жираф", "Жираф", "Жираф"]),
    ("Cancer", ["巨蟹座", "Cáncer", "Cancer", "Câncer", "Рак", "Рак", "Рак"]),
    ("Canes Venatici", ["猎犬座", "Lebreles", "Chiens de chasse", "Cães de Caça", "Гончие Псы", "Гончі Пси", "Тайгандар"]),
    ("Canis Minor", ["小犬座", "Can Menor", "Petit Chien", "Cão Menor", "Малый Пёс", "Малий Пес", "Кичи Ит"]),
    ("Capricornus", ["摩羯座", "Capricornio", "Capricorne", "Capricórnio", "Козерог", "Козоріг", "Тоо теке"]),
    ("Cepheus", ["仙王座", "Cefeo", "Céphée", "Cefeu", "Цефей", "Цефей", "Цефей"]),
    ("Cetus", ["鲸鱼座", "Ballena", "Baleine", "Baleia", "Кит", "Кит", "Кит"]),
    ("Chamaeleon", ["蝘蜓座", "Camaleón", "Caméléon", "Camaleão", "Хамелеон", "Хамелеон", "Хамелеон"]),
    ("Circinus", ["圆规座", "Compás", "Compas", "Compasso", "Циркуль", "Циркуль", "Циркуль"]),
    ("Columba", ["天鸽座", "Paloma", "Colombe", "Pomba", "Голубь", "Голуб", "Көгүчкөн"]),
    ("Coma Berenices", ["后发座", "Cabellera de Berenice", "Chevelure de Bérénice", "Cabeleira de Berenice", "Волосы Вероники", "Волосся Вероніки", "Верониканын чачы"]),
    ("Corona Australis", ["南冕座", "Corona Austral", "Couronne australe", "Coroa Austral", "Южная Корона", "Південна Корона", "Түштүк Таажы"]),
    ("Corona Borealis", ["北冕座", "Corona Boreal", "Couronne boréale", "Coroa Boreal", "Северная Корона", "Північна Корона", "Түндүк Таажы"]),
    ("Corvus", ["乌鸦座", "Cuervo", "Corbeau", "Corvo", "Ворон", "Ворон", "Карга"]),
    ("Crater", ["巨爵座", "Copa", "Coupe", "Taça", "Чаша", "Чаша", "Чаша"]),
    ("Delphinus", ["海豚座", "Delfín", "Dauphin", "Golfinho", "Дельфин", "Дельфін", "Дельфин"]),
    ("Dorado", ["剑鱼座", "Dorado", "Dorade", "Dourado", "Золотая Рыба", "Золота Риба", "Алтын балык"]),
    ("Draco", ["天龙座", "Dragón", "Dragon", "Dragão", "Дракон", "Дракон", "Ажыдаар"]),
    ("Equuleus", ["小马座", "Caballito", "Petit Cheval", "Cavalo Menor", "Малый Конь", "Мале Лоша", "Кичи Ат"]),
    ("Eridanus", ["波江座", "Erídano", "Éridan", "Erídano", "Эридан", "Ерідан", "Эридан"]),
    ("Fornax", ["天炉座", "Horno", "Fourneau", "Forno", "Печь", "Піч", "Меш"]),
    ("Grus", ["天鹤座", "Grulla", "Grue", "Grou", "Журавль", "Журавель", "Турна"]),
    ("Hercules", ["武仙座", "Hércules", "Hercule", "Hércules", "Геркулес", "Геркулес", "Геркулес"]),
    ("Horologium", ["时钟座", "Reloj", "Horloge", "Relógio", "Часы", "Годинник", "Саат"]),
    ("Hydra", ["长蛇座", "Hidra", "Hydre", "Hidra", "Гидра", "Гідра", "Гидра"]),
    ("Hydrus", ["水蛇座", "Hidra Macho", "Hydre mâle", "Hidra Macho", "Южная Гидра", "Південна Гідра", "Түштүк Гидра"]),
    ("Indus", ["印第安座", "Indio", "Indien", "Índio", "Индеец", "Індіанець", "Индеец"]),
    ("Lacerta", ["蝎虎座", "Lagarto", "Lézard", "Lagarto", "Ящерица", "Ящірка", "Кескелдирик"]),
    ("Leo Minor", ["小狮座", "León Menor", "Petit Lion", "Leão Menor", "Малый Лев", "Малий Лев", "Кичи Арстан"]),
    ("Lepus", ["天兔座", "Liebre", "Lièvre", "Lebre", "Заяц", "Заєць", "Коён"]),
    ("Libra", ["天秤座", "Libra", "Balance", "Libra", "Весы", "Терези", "Тараза"]),
    ("Lupus", ["豺狼座", "Lobo", "Loup", "Lobo", "Волк", "Вовк", "Карышкыр"]),
    ("Lynx", ["天猫座", "Lince", "Lynx", "Lince", "Рысь", "Рись", "Сүлөөсүн"]),
    ("Mensa", ["山案座", "Mesa", "Table", "Mesa", "Столовая Гора", "Столова Гора", "Столовая Гора"]),
    ("Microscopium", ["显微镜座", "Microscopio", "Microscope", "Microscópio", "Микроскоп", "Мікроскоп", "Микроскоп"]),
    ("Monoceros", ["麒麟座", "Unicornio", "Licorne", "Unicórnio", "Единорог", "Єдиноріг", "Единорог"]),
    ("Musca", ["苍蝇座", "Mosca", "Mouche", "Mosca", "Муха", "Муха", "Чымын"]),
    ("Norma", ["矩尺座", "Regla", "Règle", "Régua", "Наугольник", "Косинець", "Наугольник"]),
    ("Octans", ["南极座", "Octante", "Octant", "Oitante", "Октант", "Октант", "Октант"]),
    ("Ophiuchus", ["蛇夫座", "Ofiuco", "Ophiuchus", "Ofiúco", "Змееносец", "Змієносець", "Змееносец"]),
    ("Pavo", ["孔雀座", "Pavo Real", "Paon", "Pavão", "Павлин", "Павич", "Тоос"]),
    ("Phoenix", ["凤凰座", "Fénix", "Phénix", "Fênix", "Феникс", "Фенікс", "Феникс"]),
    ("Pictor", ["绘架座", "Caballete del Pintor", "Peintre", "Cavalete do Pintor", "Живописец", "Живописець", "Сүрөтчү"]),
    ("Pisces", ["双鱼座", "Piscis", "Poissons", "Peixes", "Рыбы", "Риби", "Балыктар"]),
    ("Piscis Austrinus", ["南鱼座", "Pez Austral", "Poisson austral", "Peixe Austral", "Южная Рыба", "Південна Риба", "Түштүк Балык"]),
    ("Puppis", ["船尾座", "Popa", "Poupe", "Popa", "Корма", "Корма", "Корма"]),
    ("Pyxis", ["罗盘座", "Brújula", "Boussole", "Bússola", "Компас", "Компас", "Компас"]),
    ("Reticulum", ["网罟座", "Retículo", "Réticule", "Retículo", "Сетка", "Сітка", "Тор"]),
    ("Sagitta", ["天箭座", "Flecha", "Flèche", "Flecha", "Стрела", "Стріла", "Жебе"]),
    ("Sculptor", ["玉夫座", "Escultor", "Sculpteur", "Escultor", "Скульптор", "Скульптор", "Скульптор"]),
    ("Scutum", ["盾牌座", "Escudo", "Écu de Sobieski", "Escudo", "Щит", "Щит", "Калкан"]),
    ("Serpens", ["巨蛇座", "Serpiente", "Serpent", "Serpente", "Змея", "Змія", "Жылан"]),
    ("Sextans", ["六分仪座", "Sextante", "Sextant", "Sextante", "Секстант", "Секстант", "Секстант"]),
    ("Telescopium", ["望远镜座", "Telescopio", "Télescope", "Telescópio", "Телескоп", "Телескоп", "Телескоп"]),
    ("Triangulum", ["三角座", "Triángulo", "Triangle", "Triângulo", "Треугольник", "Трикутник", "Үч бурчтук"]),
    ("Triangulum Australe", ["南三角座", "Triángulo Austral", "Triangle austral", "Triângulo Austral", "Южный Треугольник", "Південний Трикутник", "Түштүк Үч бурчтук"]),
    ("Tucana", ["杜鹃座", "Tucán", "Toucan", "Tucano", "Тукан", "Тукан", "Тукан"]),
    ("Vela", ["船帆座", "Velas", "Voiles", "Vela", "Паруса", "Вітрила", "Желкендер"]),
    ("Virgo", ["室女座", "Virgo", "Vierge", "Virgem", "Дева", "Діва", "Кыз"]),
    ("Volans", ["飞鱼座", "Pez Volador", "Poisson volant", "Peixe Voador", "Летучая Рыба", "Летюча Риба", "Учуучу балык"]),
    ("Vulpecula", ["狐狸座", "Zorra", "Petit Renard", "Raposa", "Лисичка", "Лисичка", "Түлкү"]),

    // Orion & Featured Bright Star Names
    ("Betelgeuse", ["参宿四", "Betelgeuse", "Bételgeuse", "Betelgeuse", "Бетельгейзе", "Бетельгейзе", "Бетельгейзе"]),
    ("Bellatrix", ["参宿五", "Bellatrix", "Bellatrix", "Bellatrix", "Беллатрикс", "Беллатрікс", "Беллатрикс"]),
    ("Alnilam", ["参宿二", "Alnilam", "Alnilam", "Alnilam", "Альнилам", "Альнілам", "Альнилам"]),
    ("Rigel", ["参宿七", "Rigel", "Rigel", "Rigel", "Ригель", "Рігель", "Ригель"]),

    // 24 Curated 3D Landmarks (short_name, name, note)
    ("Solar System (Sun)", ["太阳系（太阳）", "Sistema Solar (Sol)", "Système solaire (Soleil)", "Sistema Solar (Sol)", "Солнечная система (Солнце)", "Сонячна система (Сонце)", "Күн системасы (Күн)"]),
    ("Solar System", ["太阳系", "Sistema Solar", "Système solaire", "Sistema Solar", "Солнечная система", "Сонячна система", "Күн системасы"]),

    ("M7 — Ptolemy's Cluster (NGC 6475)", ["M7 — 托勒密星团 (NGC 6475)", "M7 — Cúmulo de Ptolomeo (NGC 6475)", "M7 — Amas de Ptolémée (NGC 6475)", "M7 — Aglomerado de Ptolomeu (NGC 6475)", "M7 — Скопление Птолемея (NGC 6475)", "M7 — Скупчення Птолемея (NGC 6475)", "M7 — Птолемей чогулмасы (NGC 6475)"]),
    ("M7 (Ptolemy's Cluster)", ["M7（托勒密星团）", "M7 (Cúmulo de Ptolomeo)", "M7 (amas de Ptolémée)", "M7 (Aglomerado de Ptolomeu)", "M7 (Скопление Птолемея)", "M7 (Скупчення Птолемея)", "M7 (Птолемей чогулмасы)"]),

    ("Pleiades (M45)", ["昴星团 (M45)", "Pléyades (M45)", "Pléiades (M45)", "Plêiades (M45)", "Плеяды (M45)", "Плеяди (M45)", "Үркөр (M45)"]),

    ("Hyades Cluster", ["毕星团", "Cúmulo de las Híades", "Amas des Hyades", "Aglomerado das Híades", "Скопление Гиады", "Скупчення Гіади", "Гиадалар чогулмасы"]),
    ("Hyades", ["毕星团", "Híades", "Hyades", "Híades", "Гиады", "Гіади", "Гиадалар"]),

    ("M6 — Butterfly Cluster (NGC 6405)", ["M6 — 蝴蝶星团 (NGC 6405)", "M6 — Cúmulo de la Mariposa (NGC 6405)", "M6 — Amas du Papillon (NGC 6405)", "M6 — Aglomerado da Borboleta (NGC 6405)", "M6 — Скопление Бабочка (NGC 6405)", "M6 — Скупчення Метелик (NGC 6405)", "M6 — Көпөлөк чогулмасы (NGC 6405)"]),
    ("M6 (Butterfly)", ["M6（蝴蝶星团）", "M6 (Mariposa)", "M6 (Papillon)", "M6 (Borboleta)", "M6 (Бабочка)", "M6 (Метелик)", "M6 (Көпөлөк)"]),

    ("Orion Nebula (M42)", ["猎户座大星云 (M42)", "Nebulosa de Orión (M42)", "Nébuleuse d'Orion (M42)", "Nebulosa de Órion (M42)", "Туманность Ориона (M42)", "Туманність Оріона (M42)", "Орион тумандуулугу (M42)"]),
    ("Orion (M42)", ["猎户星云 (M42)", "Orión (M42)", "Orion (M42)", "Órion (M42)", "Орион (M42)", "Оріон (M42)", "Орион (M42)"]),

    ("Beehive Cluster (M44 / Praesepe)", ["鬼星团 / 蜂巢星团 (M44)", "Cúmulo del Pesebre (M44)", "Amas de la Crèche (M44)", "Aglomerado do Presépio (M44)", "Скопление Ясли (M44)", "Скупчення Ясла (M44)", "Уя чогулмасы (M44)"]),
    ("Beehive (M44)", ["蜂巢星团 (M44)", "Pesebre (M44)", "Crèche (M44)", "Presépio (M44)", "Ясли (M44)", "Ясла (M44)", "Уя (M44)"]),

    ("Antares (α Scorpii)", ["心宿二 / 安塔瑞斯 (α Sco)", "Antares (α Scorpii)", "Antarès (α Scorpii)", "Antares (α Scorpii)", "Антарес (α Скорпиона)", "Антарес (α Скорпіона)", "Антарес (α Чаян)"]),
    ("Antares", ["心宿二", "Antares", "Antarès", "Antares", "Антарес", "Антарес", "Антарес"]),

    ("Sirius (α Canis Majoris)", ["天狼星 (α CMa)", "Sirio (α Canis Majoris)", "Sirius (α Canis Majoris)", "Sirius (α Canis Majoris)", "Сириус (α Большого Пса)", "Сіріус (α Великого Пса)", "Сириус (α Чоң Ит)"]),
    ("Sirius", ["天狼星", "Sirio", "Sirius", "Sirius", "Сириус", "Сіріус", "Сириус"]),

    ("Alpha Centauri", ["半人马座 α / 南门二", "Alfa Centauri", "Alpha du Centaure", "Alfa Centauri", "Альфа Центавра", "Альфа Центавра", "Альфа Центавра"]),
    ("α Centauri", ["南门二", "α Centauri", "α du Centaure", "α Centauri", "α Центавра", "α Центавра", "α Центавра"]),

    ("Vega (α Lyrae)", ["织女星 (α Lyr)", "Vega (α Lyrae)", "Véga (α Lyrae)", "Vega (α Lyrae)", "Вега (α Лиры)", "Вега (α Ліри)", "Вега (α Лира)"]),
    ("Vega", ["织女星", "Vega", "Véga", "Vega", "Вега", "Вега", "Вега"]),

    ("Arcturus (α Boötis)", ["大角星 (α Boo)", "Arturo (α Boötis)", "Arcturus (α Boötis)", "Arcturus (α Boötis)", "Арктур (α Волопаса)", "Арктур (α Волопаса)", "Арктур (α Boötis)"]),
    ("Arcturus", ["大角星", "Arturo", "Arcturus", "Arcturus", "Арктур", "Арктур", "Арктур"]),

    ("Betelgeuse (α Orionis)", ["参宿四 (α Ori)", "Betelgeuse (α Orionis)", "Bételgeuse (α Orionis)", "Betelgeuse (α Orionis)", "Бетельгейзе (α Ориона)", "Бетельгейзе (α Оріона)", "Бетельгейзе (α Орион)"]),

    ("Rigel (β Orionis)", ["参宿七 (β Ori)", "Rigel (β Orionis)", "Rigel (β Orionis)", "Rigel (β Orionis)", "Ригель (β Ориона)", "Рігель (β Оріона)", "Ригель (β Орион)"]),

    ("Lagoon Nebula (M8)", ["礁湖星云 (M8)", "Nebulosa de la Laguna (M8)", "Nébuleuse de la Lagune (M8)", "Nebulosa da Lagoa (M8)", "Туманность Лагуна (M8)", "Туманність Лагуна (M8)", "Лагуна тумандуулугу (M8)"]),
    ("Lagoon (M8)", ["礁湖星云 (M8)", "Laguna (M8)", "Lagune (M8)", "Lagoa (M8)", "Лагуна (M8)", "Лагуна (M8)", "Лагуна (M8)"]),

    ("Carina Nebula (NGC 3372)", ["船底座星云 (NGC 3372)", "Nebulosa de Carina (NGC 3372)", "Nébuleuse de la Carène (NGC 3372)", "Nebulosa de Carina (NGC 3372)", "Туманность Киля (NGC 3372)", "Туманність Кіля (NGC 3372)", "Киль тумандуулугу (NGC 3372)"]),
    ("Carina Nebula", ["船底座星云", "Nebulosa Carina", "Nébuleuse Carène", "Nebulosa Carina", "Туманность Киля", "Туманність Кіля", "Киль тумандуулугу"]),

    ("Coma Star Cluster (Mel 111)", ["后发座星团 (Mel 111)", "Cúmulo de Coma (Mel 111)", "Amas de la Chevelure (Mel 111)", "Aglomerado de Coma (Mel 111)", "Скопление Волосы Вероники (Mel 111)", "Скупчення Волосся Вероніки (Mel 111)", "Кома чогулмасы (Mel 111)"]),
    ("Coma Cluster", ["后发星团", "Cúmulo Coma", "Amas Coma", "Aglomerado Coma", "Волосы Вероники", "Волосся Вероніки", "Кома чогулмасы"]),

    ("Southern Pleiades (IC 2602)", ["南昴星团 (IC 2602)", "Pléyades del Sur (IC 2602)", "Pléiades du Sud (IC 2602)", "Plêiades do Sul (IC 2602)", "Южные Плеяды (IC 2602)", "Південні Плеяди (IC 2602)", "Түштүк Үркөр (IC 2602)"]),
    ("S. Pleiades", ["南昴星团", "Pléyades Sur", "Pléiades Sud", "Plêiades Sul", "Южные Плеяды", "Південні Плеяди", "Түштүк Үркөр"]),

    ("Alpha Persei Cluster (Mel 20)", ["英仙座 α 星团 (Mel 20)", "Cúmulo de Alfa Persei (Mel 20)", "Amas d'Alpha Persei (Mel 20)", "Aglomerado de Alfa Persei (Mel 20)", "Скопление α Персея (Mel 20)", "Скупчення α Персея (Mel 20)", "α Персей чогулмасы (Mel 20)"]),
    ("α Persei Cluster", ["英仙 α 星团", "Cúmulo α Persei", "Amas α Persei", "Aglom. α Persei", "Скопл. α Персея", "Скупч. α Персея", "α Персей чогулмасы"]),

    ("Southern Beehive (NGC 2516)", ["南蜂巢星团 (NGC 2516)", "Pesebre del Sur (NGC 2516)", "Crèche du Sud (NGC 2516)", "Presépio do Sul (NGC 2516)", "Южные Ясли (NGC 2516)", "Південні Ясла (NGC 2516)", "Түштүк Уя (NGC 2516)"]),

    ("Double Cluster (h & χ Persei)", ["双星团 (英仙座 h 与 χ)", "Cúmulo Doble (h y χ Persei)", "Double Amas (h et χ Persei)", "Aglomerado Duplo (h e χ Persei)", "Двойное скопление (h и χ Персея)", "Подвійне скупчення (h і χ Персея)", "Кош чогулма (h жана χ Персей)"]),
    ("Double Cluster", ["双星团", "Cúmulo Doble", "Double Amas", "Aglomerado Duplo", "Двойное скопление", "Подвійне скупчення", "Кош чогулма"]),

    ("Helix Nebula (NGC 7293)", ["螺旋星云 (NGC 7293)", "Nebulosa de la Hélice (NGC 7293)", "Nébuleuse de l'Hélice (NGC 7293)", "Nebulosa da Hélice (NGC 7293)", "Туманность Улитка (NGC 7293)", "Туманність Равлик (NGC 7293)", "Спираль тумандуулугу (NGC 7293)"]),
    ("Helix Nebula", ["螺旋星云", "Nebulosa Hélice", "Nébuleuse Hélice", "Nebulosa Hélice", "Туманность Улитка", "Туманність Равлик", "Спираль тумандуулугу"]),

    ("Ring Nebula (M57)", ["环状星云 (M57)", "Nebulosa del Anillo (M57)", "Nébuleuse de l'Anneau (M57)", "Nebulosa do Anel (M57)", "Туманность Кольцо (M57)", "Туманність Кільце (M57)", "Шакек тумандуулугу (M57)"]),
    ("Ring (M57)", ["环状星云 (M57)", "Anillo (M57)", "Anneau (M57)", "Anel (M57)", "Кольцо (M57)", "Кільце (M57)", "Шакек (M57)"]),

    ("North America Nebula (NGC 7000)", ["北美洲星云 (NGC 7000)", "Nebulosa Norteamérica (NGC 7000)", "Nébuleuse Amérique du Nord (NGC 7000)", "Nebulosa América do Norte (NGC 7000)", "Туманность Северная Америка (NGC 7000)", "Туманність Північна Америка (NGC 7000)", "Түндүк Америка тумандуулугу (NGC 7000)"]),
    ("N. America Neb.", ["北美洲星云", "Neb. Norteamérica", "Néb. Amérique N.", "Neb. América N.", "Сев. Америка", "Півн. Америка", "Түнд. Америка"]),

    ("Rosette Nebula (NGC 2244)", ["玫瑰星云 (NGC 2244)", "Nebulosa de la Roseta (NGC 2244)", "Nébuleuse de la Rosette (NGC 2244)", "Nebulosa da Roseta (NGC 2244)", "Туманность Розетка (NGC 2244)", "Туманність Розетка (NGC 2244)", "Розетка тумандуулугу (NGC 2244)"]),
    ("Rosette Nebula", ["玫瑰星云", "Nebulosa Roseta", "Nébuleuse Rosette", "Nebulosa Roseta", "Туманность Розетка", "Туманність Розетка", "Розетка тумандуулугу"]),

    ("Barnard's Star", ["巴纳德星", "Estrella de Barnard", "Étoile de Barnard", "Estrela de Barnard", "Звезда Барнарда", "Зоря Барнарда", "Барнард жылдызы"]),

    ("Procyon (α Canis Minoris)", ["南河三 (α CMi)", "Proción (α Canis Minoris)", "Procyon (α Canis Minoris)", "Procyon (α Canis Minoris)", "Процион (α Малого Пса)", "Проціон (α Малого Пса)", "Процион (α CMi)"]),
    ("Procyon", ["南河三", "Proción", "Procyon", "Procyon", "Процион", "Проціон", "Процион"]),

    ("Altair (α Aquilae)", ["河鼓二 / 牛郎星 (α Aql)", "Altair (α Aquilae)", "Altaïr (α Aquilae)", "Altair (α Aquilae)", "Альтаир (α Орла)", "Альтаїр (α Орла)", "Альтаир (α Бүркүт)"]),
    ("Altair", ["牛郎星", "Altair", "Altaïr", "Altair", "Альтаир", "Альтаїр", "Альтаир"]),

    ("Aldebaran (α Tauri)", ["毕宿五 (α Tau)", "Aldebarán (α Tauri)", "Aldébaran (α Tauri)", "Aldebarã (α Tauri)", "Альдебаран (α Тельца)", "Альдебаран (α Тільця)", "Альдебаран (α Букачар)"]),
    ("Aldebaran", ["毕宿五", "Aldebarán", "Aldébaran", "Aldebarã", "Альдебаран", "Альдебаран", "Альдебаран"]),

    ("Canopus (α Carinae)", ["老人星 (α Car)", "Canopo (α Carinae)", "Canopus (α Carinae)", "Canopus (α Carinae)", "Канопус (α Киля)", "Канопус (α Кіля)", "Канопус (α Киль)"]),
    ("Canopus", ["老人星", "Canopo", "Canopus", "Canopus", "Канопус", "Канопус", "Канопус"]),

    ("Polaris (α Ursae Minoris)", ["北极星 / 勾陈一 (α UMi)", "Polaris (α Ursae Minoris)", "Étoile Polaire (α Ursae Minoris)", "Polaris (α Ursae Minoris)", "Полярная звезда (α Малой Медведицы)", "Полярна зоря (α Малої Ведмедиці)", "Алтын Казык (α Кичи Жетиген)"]),
    ("Polaris", ["北极星", "Polaris", "Polaire", "Polaris", "Полярная", "Полярна", "Алтын Казык"]),

    ("Deneb (α Cygni)", ["天津四 (α Cyg)", "Deneb (α Cygni)", "Deneb (α Cygni)", "Deneb (α Cygni)", "Денеб (α Лебедя)", "Денеб (α Лебедя)", "Денеб (α Ак куу)"]),
    ("Deneb", ["天津四", "Deneb", "Deneb", "Deneb", "Денеб", "Денеб", "Денеб"]),

    ("Galactic Center (Sgr A*)", ["银河系中心 (Sgr A*)", "Centro Galáctico (Sgr A*)", "Centre galactique (Sgr A*)", "Centro Galáctico (Sgr A*)", "Центр Галактики (Sgr A*)", "Центр Галактики (Sgr A*)", "Галактика борбору (Sgr A*)"]),
    ("Galactic Center", ["银河中心", "Centro Galáctico", "Centre galactique", "Centro Galáctico", "Центр Галактики", "Центр Галактики", "Галактика борбору"]),
];
