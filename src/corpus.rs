//! Синтетический корпус для автономного прогона рендера.
//!
//! Симптом пользователя — «съеденные последние символы» — живёт на границе
//! буфера ratatui и сетки терминала. TestBackend сверяет БУФЕР и потому
//! физически не видит этот класс дефектов; оракул — сетка живого терминала
//! ([`crate::screen_check`]), а топливо для него — кодовые точки, в которых
//! ширина глифа, длина графен-кластера или реакция эмулятора расплывчаты:
//!
//! * восточноазиатская ширина — `Wide`/`Ambiguous` расходятся между
//!   таблицами Unicode, tmux и kitty;
//! * графен-кластеры — ZWJ, вариационные селекторы, тонирование кожи,
//!   chains комбинирующих знаков: одна ячейка на N кодовых точек;
//! * невидимые кодовые точки — нулевая ширина при неотсутствующем глифе;
//! * VT-управляющие байты в ТЕЛЕ сообщения: тело приходит из сети как есть,
//!   нигде не фильтруется, а `ESC`/BEL/BS/NEL сдвигают карету мимо кадра.
//!
//! Каждый кейс — ОДНА строка тела сообщения: без `'\n'`, чтобы прогон
//! добавлял его в буфер как ОДНО сообщение (перенос — отдельная, тоже
//! проверяемая фаза). Хвостовой маркер [`tail_marker`] позволяет оракулу
//! отличить «съеден последний символ» от «сообщение не доехало».

/// Один кейс: класс, короткая метка внутри класса и тело сообщения.
#[derive(Debug, Clone)]
pub struct Case {
    pub group: &'static str,
    pub name: &'static str,
    pub body: String,
}

/// Хвостовой маркер кейса. Печатный, без пробелов, уникален в кадре: по нему
/// прогон отвечает на вопрос «последние символы до терминала дошли».
pub fn tail_marker(idx: usize) -> String {
    format!("{idx:02}tail{idx:02}end")
}

impl Case {
    /// Тело так, как его увидит буфер: номер, метка класса и маркер в самом
    /// конце. Метка внутри тела, а не в префиксе строки — прогон подаёт кейс
    /// через боевой путь сообщения, где префикс рисует рендер.
    pub fn body_with_tail(&self, idx: usize) -> String {
        format!(
            "{idx:02} [{}/{}] {} {}",
            self.group,
            self.name,
            self.body,
            tail_marker(idx)
        )
    }
}

/// Все кейсы корпуса в порядке классов.
pub fn cases() -> Vec<Case> {
    // Класс задаётся один раз на группу: литералы ниже — только данные.
    let mut groups: Vec<(&'static str, Vec<(&'static str, &'static str)>)> = Vec::new();
    let mut g = |group: &'static str, items: Vec<(&'static str, &'static str)>| {
        groups.push((group, items));
    };

    g(
        "plain",
        vec![
            ("ascii", "the quick brown fox jumps over the lazy dog 0123456789"),
            ("latin-case", "The Quick Brown Fox JUMPS OVER the lazy DOG!"),
            (
                "latin-accents",
                "Cr\u{e8}me br\u{fb}l\u{e9}e caf\u{e9} \u{fc}ber na\u{ef}ve caf\u{e9} \u{ffa} \u{d6}",
            ),
            ("cyrillic", "\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}, \u{44d}\u{442}\u{43e} \u{43e}\u{431}\u{44b}\u{447}\u{43d}\u{43e}\u{435} \u{441}\u{43e}\u{43e}\u{431}\u{449}\u{435}\u{43d}\u{438}\u{435}"),
            ("cyrillic-mixed", "\u{41f}\u{440}\u{438}\u{432}\u{435}t abc 123 \u{43a}\u{43e}\u{43d}\u{435}\u{446}"),
            ("punct", "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~"),
            ("digits-symbols", "0123456789 +-=%#@&*"),
            ("url", "http://example.com/a/b/c?q=1&r=2#frag"),
        ],
    );

    g(
        "cjk",
        vec![
            ("hanzi", "\u{4f60}\u{597d}\u{4e16}\u{754c} \u{4e2d}\u{6587}\u{6d4b}\u{8bd5}"),
            ("kankaku", "\u{65e5}\u{672c}\u{8a9e}\u{306f}\u{82e5}\u{5e72}\u{3067}\u{3059}"),
            ("kana", "\u{3042}\u{3044}\u{3046}\u{3048}\u{304a} \u{30ab}\u{30ad}\u{30af}\u{30b1}\u{30b3}"),
            ("katakana-long", "\u{30de}\u{30fc}\u{30eb}\u{30c1}\u{30e1}\u{30c7}\u{30a3}\u{30a2}"),
            ("hangul", "\u{d55c}\u{ad6d}\u{c5b4} \u{d14c}\u{c2a4}\u{d2b8} \u{b178}\u{b798}\u{c0c1} \u{d559}"),
            ("hangul-jamo", "\u{1112}\u{1161}\u{11ab} \u{1100}\u{1161}\u{11a8}"),
            ("bopomofo", "\u{3105}\u{3107}\u{3109}\u{310b}\u{310d}\u{310f}"),
            ("cjk-punct", "\u{3001}\u{3002}\u{300c}\u{300d}\u{300e}\u{300f}\u{3010}\u{3011}\u{300a}\u{300b}"),
            ("iteration-marks", "\u{3042}\u{309d}\u{3044}\u{309f}\u{3046}\u{30fd} \u{30ab}\u{30f6}\u{30ad}\u{30f7}"),
            ("cjk-ext-a", "\u{3402}\u{3403}\u{4db5}\u{4db6}"),
            ("quotation-marks-cjk", "\u{ff02}\u{4e2d}\u{6587}\u{ff07} \u{300c}\u{65e5}\u{672c}\u{300d}"),
        ],
    );

    g(
        "wide",
        vec![
            ("fullwidth", "\u{ff21}\u{ff22}\u{ff23}\u{ff3a} \u{ff41}\u{ff42}\u{ff43}\u{ff5a} \u{ff10}\u{ff11}\u{ff19}"),
            ("halfwidth-kana", "\u{ff66}\u{ff67}\u{ff68}\u{ff69}\u{ff6a} \u{ff71}\u{ff72}\u{ff73}\u{ff74}"),
            ("halfwidth-hangul", "\u{ffa1}\u{ffa2}\u{ffa3}\u{ffa4}\u{ffa5}"),
            ("ideographic-space", "a\u{3000}b\u{3000}\u{3000}c"),
            ("enclosed", "\u{2460}\u{2461}\u{2462} \u{3220}\u{3221} \u{1f101}\u{1f102}"),
            ("squares", "\u{1f130}\u{1f131}\u{1f132} \u{3299}\u{3297}"),
            ("a-frame-park", "\u{1f170}\u{1f171} \u{1f17e} \u{303d} \u{3030}"),
            ("quadrants", "\u{25f0}\u{25f3}\u{25f5}\u{25f6}\u{25f7}\u{25fa}\u{25fb}"),
        ],
    );

    g(
        "emoji",
        vec![
            ("basic", "\u{1f600}\u{1f601}\u{1f602} \u{2764} \u{2763}"),
            ("vs16", "\u{2764}\u{fe0f} \u{26a1}\u{fe0f} \u{274c}\u{fe0f}"),
            ("vs15", "\u{2764}\u{fe0e} \u{26a1}\u{fe0e} \u{231a}\u{fe0e}"),
            ("keycap", "1\u{fe0f}\u{20e3} 2\u{fe0f}\u{20e3} #\u{fe0f}\u{20e3} *\u{fe0f}\u{20e3}"),
            ("keycap-no-vs", "1\u{20e3} 9\u{20e3}"),
            ("misc-symbols", "\u{2660}\u{2665}\u{2666}\u{2663} \u{263a}\u{2639} \u{2764}"),
            ("dingbats", "\u{2702}\u{2705}\u{2708}\u{2709}\u{270c}\u{270d}\u{270f}"),
            ("arrows", "\u{2190}\u{2191}\u{2192}\u{2193}\u{2194}\u{21a9}\u{21aa}"),
            ("newer-emoji", "\u{1fa79}\u{1fae1}\u{1faf6}\u{1f972}\u{1f973}"),
            ("kbd-tag", "\u{1f511}\u{1f512}\u{1f5dc} \u{231b}\u{23f0}\u{23f3}"),
            ("cjk-emoji", "\u{1f250}\u{1f251}\u{1f21a}\u{1f22f} \u{65e5}\u{1f600}\u{672c}"),
            ("box-emoji", "\u{1f532}\u{1f533}\u{2b1b}\u{2b1c}\u{25a0}\u{25a1}"),
        ],
    );

    g(
        "zwj",
        vec![
            ("family", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}"),
            ("family2", "\u{1f469}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}"),
            ("profession", "\u{1f469}\u{200d}\u{1f4bb} \u{1f468}\u{200d}\u{2695}\u{fe0f}"),
            ("athlete", "\u{1f3c3}\u{200d}\u{2642}\u{fe0f} \u{1f3cc}\u{fe0f}\u{200d}\u{2640}\u{fe0f}"),
            ("heart-hand", "\u{1f9d1}\u{200d}\u{1f91d}\u{200d}\u{1f9d1}"),
            ("cat-face", "\u{1f431}\u{200d}\u{1f4cb} \u{1f63a}\u{200d}\u{1f4a4}"),
            ("rainbow-flag", "\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}"),
            ("black-cat", "\u{1f408}\u{200d}\u{2b1b}"),
            ("link-only", "a\u{200d}b\u{200d}c"),
            ("trailing-zwj", "\u{1f600}\u{200d} \u{65e5}\u{200d} \u{41}\u{200d}"),
            ("leading-zwj", "\u{200d}\u{1f600} \u{200d}\u{41}"),
            ("zwj-long", "\u{1f469}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}\u{200d}\u{1f415}"),
        ],
    );

    g(
        "flags",
        vec![
            ("ru", "\u{1f1f7}\u{1f1fa}"),
            ("us", "\u{1f1fa}\u{1f1f8}"),
            ("de", "\u{1f1e9}\u{1f1ea}"),
            ("gb-sct", "\u{1f3f4}\u{e0067}\u{e0073}\u{e0063}\u{e0074}\u{e007f}"),
            ("gb-eng", "\u{1f3f4}\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}"),
            ("lone-ri", "\u{1f1f7}a \u{1f1fa}b"),
            ("three-ri", "\u{1f1f7}\u{1f1fa}\u{1f1e9} \u{1f1ea}\u{1f1fa}"),
            ("five-ri", "\u{1f1f7}\u{1f1fa}\u{1f1fa}\u{1f1f8}\u{1f1e9}"),
            ("tag-chars", "\u{e0020}\u{e0021} \u{e007e}\u{e007f}"),
            ("language-tag", "\u{e0001}a\u{e0021}\u{e007f}b"),
        ],
    );

    g(
        "combining",
        vec![
            ("acute", "e\u{301} e\u{301}e\u{301} \u{435}\u{301}"),
            ("stack4", "a\u{301}\u{302}\u{303}\u{304} b\u{305}\u{306}\u{307}\u{308}"),
            ("stack8", "x\u{300}\u{301}\u{302}\u{303}\u{304}\u{305}\u{306}\u{307}\u{308}"),
            ("stack16", "y\u{1dc0}\u{1dc1}\u{1dc2}\u{1dc3}\u{1dc4}\u{1dc5}\u{1dc6}\u{1dc7}\u{1dc8}\u{1dc9}\u{1dca}\u{1dcb}\u{1dcc}\u{1dcd}\u{1dce}\u{1dcf}"),
            ("below", "\u{430}\u{323}\u{431}\u{324}\u{432}\u{325}\u{433}\u{326}"),
            ("cyrillic-titlo", "\u{4d9}\u{300} \u{450}\u{301} \u{401}\u{308}"),
            ("greek", "\u{3b1}\u{301}\u{3b2}\u{313}\u{3b3}\u{342} \u{1f00}\u{1f01}\u{1f02}\u{1f03}"),
            ("vietnamese", "\u{1eb7}\u{1eb9} \u{1ec7}\u{1ec9} o\u{31b}\u{301} \u{1ea7}\u{1ead}"),
            ("hangul-tone", "\u{d55c}\u{7f45} \u{ac00}\u{302}"),
            ("devanagari", "\u{915}\u{93f}\u{930}\u{94d}\u{930}\u{93c} \u{915}\u{94d}\u{937}\u{930}\u{94d}\u{92e}\u{93e}"),
            ("devanagari-matras", "\u{905}\u{93e}\u{902}\u{906}\u{940}\u{901}\u{914}\u{951}\u{952}\u{953}"),
            ("thai", "\u{e01}\u{e31}\u{e48}\u{e01}\u{e38}\u{e21}\u{e4c} \u{e01}\u{e33}\u{e44}\u{e15}\u{e45}"),
            ("lao-khmer", "\u{e81}\u{eb1}\u{e99}\u{eb2} \u{1780}\u{17d2}\u{1781}\u{17c1}"),
            ("tibetan", "\u{f68}\u{f7f}\u{f60}\u{f71}\u{f72}\u{f74} \u{f83}\u{f80}"),
            ("arabic-marks", "\u{645}\u{64e}\u{631}\u{652}\u{62d}\u{64f}\u{628}\u{670}\u{647}"),
            ("hebrew-points", "\u{5d0}\u{5b0}\u{5d1}\u{5b7}\u{5d2}\u{5b8}\u{5d3}\u{5b1}\u{5d4}\u{5b3}"),
            ("cantillation", "\u{5d0}\u{591}\u{5d1}\u{596}\u{5d2}\u{5a5}\u{5d3}\u{5ae}"),
            ("syriac", "\u{710}\u{730}\u{711}\u{732}\u{712}\u{734}\u{713}\u{735}"),
            ("cjk-marks", "\u{4e2d}\u{4e8c}\u{302a}\u{3003}\u{3002}\u{302}"),
            ("half-marks", "\u{fe20}\u{430}\u{fe21}\u{fe22}\u{431}\u{fe23}"),
            ("cgj", "a\u{34f}\u{301}b \u{1100}\u{34f}\u{1161}"),
            ("grapheme-extend", "\u{41}\u{fe0f}b \u{65e5}\u{fe0f}\u{672c}"),
        ],
    );

    g(
        "nfd",
        vec![
            ("latin-nfd", "Cafe\u{301} ren\u{6f3}sume\u{301} na\u{69f}ve\u{308}"),
            ("german-nfd", "uber\u{308}stra\u{6f9}e \u{41}\u{308}\u{42}\u{308}\u{43}\u{308}"),
            ("cyrillic-nfd", "\u{435}\u{308}\u{435}\u{301} \u{450} \u{410}\u{301}\u{410}\u{308}"),
            ("korean-nfd", "\u{1100}\u{1161}\u{11a8} \u{1103}\u{1161}\u{11ab}\u{1103}"),
            ("viet-nfd", "e\u{323}\u{301}\u{302} \u{6f}\u{31b}\u{301}\u{323} \u{1ea1}a\u{300}a\u{309}a\u{323}"),
            ("greek-nfd", "\u{3c1}\u{3c5}\u{304}\u{301}\u{3c3}\u{3bc}\u{3b1}\u{3c4}\u{3b1}\u{3c2}"),
            ("macron-breve", "a\u{304} a\u{306} a\u{30c} a\u{307} a\u{327} a\u{328}"),
            ("circle-dot", "a\u{366}b\u{367}c\u{368}d\u{369}e\u{36a}f\u{36b}"),
            ("full-nfd-name", "\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442} e\u{301} \u{65e5}\u{672c}\u{8a9e} \u{1f600}"),
        ],
    );

    g(
        "zerowidth",
        vec![
            ("zwsp", "a\u{200b}b\u{200b}\u{200b}c \u{65e5}\u{200b}\u{672c}"),
            ("zwnj", "a\u{200c}b\u{200c}c \u{915}\u{93f}\u{930}\u{200c}\u{930}\u{94d}\u{930}"),
            ("word-joiner", "a\u{2060}b\u{2060}c"),
            ("invisible-times", "a\u{2062}b\u{2063}c\u{2064}d"),
            ("bom", "\u{feff}a\u{feff}b \u{feff}\u{feff}c"),
            ("soft-hyphen", "\u{441}\u{43e}\u{444}\u{435}\u{442}\u{ad}\u{43a}\u{43e}\u{0444}\u{44c} a\u{ad}b\u{ad}c"),
            ("mongolian", "\u{1820}\u{1821}\u{1822}\u{1823}\u{180e}\u{1820}\u{180e}\u{1821}"),
            ("zero-marks", "a\u{200e}b\u{200f}c \u{2064}d"),
            ("hangul-filler", "\u{1160}\u{1161}\u{1162} \u{3164}\u{3164}\u{318e}"),
            ("braille-blank", "\u{2800}\u{2800}a\u{2800} \u{28ff}\u{2801}"),
            ("interlinear", "\u{fffb}\u{fffc}\u{fffd}\u{ffe0}\u{ffe1}\u{ffe2} \u{ffe3}\u{ffe4}\u{ffe5}"),
            ("aops", "\u{2061}\u{2062}\u{2063}\u{2064} \u{206a}\u{206b}"),
        ],
    );

    g(
        "bidi",
        vec![
            ("arabic", "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{627}\u{644}\u{639}\u{627}\u{644}\u{645}"),
            ("hebrew", "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5d4}\u{5e2}\u{5d9}\u{5db} \u{5e2}\u{5d1}\u{5e8}\u{5d9}\u{5ea}"),
            ("hebrew-num", "\u{5de}\u{5e2}\u{5e7}\u{5e0} 1234 \u{5e9}\u{5d2}\u{5dc}\u{5d5}\u{5dd}"),
            ("rlo", "abc\u{202e}def\u{202c}ghi"),
            ("rle", "\u{202b}\u{5d0}\u{5d1}\u{5d2}\u{202c} x"),
            ("lre-rle", "\u{202a}a\u{202b}b\u{202c}c\u{202c}d"),
            ("lro", "\u{202d}\u{631}\u{627}\u{62d}\u{628}\u{202c} \u{430}\u{431}\u{432}"),
            ("lro-open", "\u{202d}abc \u{645}\u{631}\u{62d}\u{628}\u{627}"),
            ("fsi-pdi", "\u{2068}\u{5d0}\u{5d1}\u{2069} \u{2066}\u{645}\u{631}\u{2069}"),
            ("isolates", "a\u{2066}b\u{2067}c\u{2068}d\u{2069}e"),
            ("rtl-marks", "\u{5d0}\u{5d1}\u{200f} \u{645}\u{631}\u{200e} \u{200f}\u{200e}x"),
            ("bidi-with-cjk", "\u{65e5}\u{672c}\u{200f}\u{5d0}\u{5d1}\u{200e}\u{430}\u{431}"),
            ("bidi-dir", "\u{61}\u{62}\u{202a}\u{63}\u{202a}\u{64}\u{202c}\u{65}"),
            ("bidi-eol", "text \u{200f} \u{645}\u{631}\u{62d}\u{628}\u{627}"),
            ("bidi-numbers", "\u{627}\u{644}\u{633}\u{639}\u{627}\u{62f}\u{629} 1 234 567 +7-900-123-45-67"),
            ("bidi-with-emoji", "\u{2764}\u{fe0f}\u{200f} \u{1f600}\u{200e}\u{5d0}"),
        ],
    );

    g(
        "ambiguous",
        vec![
            ("c1", "\u{00a1}\u{00a2}\u{00a3}\u{00a4}\u{00a5}\u{00a6}\u{00a7}\u{00a8}"),
            ("c2", "\u{00a9}\u{00aa}\u{00ab}\u{00ac}\u{00ae}\u{00af}\u{00b0}\u{00b1}"),
            ("c2b", "\u{00b4}\u{00b5}\u{00b6}\u{00b7}\u{00b8}\u{00b9}\u{00ba}\u{00bb}\u{00bc}"),
            ("c3", "\u{00bd}\u{00be}\u{00bf}\u{00d7}\u{00f7} \u{02c6}\u{02dc}"),
            ("general-punct", "\u{2013}\u{2014}\u{2018}\u{2019}\u{201a}\u{201c}\u{201d}\u{201e}\u{201f}"),
            ("general-punct2", "\u{2020}\u{2021}\u{2022}\u{2025}\u{2026}\u{2030}\u{2032}\u{2033}"),
            ("numbers", "\u{203a}\u{2039}\u{2044}\u{207a}\u{207b}\u{207c}\u{207d}\u{207e}"),
            ("letters", "\u{2103}\u{2105}\u{2109}\u{2113}\u{2116}\u{2120}\u{2122}\u{2126}\u{212b}"),
            ("roman", "\u{2160}\u{2161}\u{2162}\u{2170}\u{2171} \u{2153}\u{215b}"),
            ("arrows", "\u{2190}\u{2191}\u{2192}\u{2193}\u{2194}\u{2195}\u{21b0}\u{21bc}"),
            ("math", "\u{2200}\u{2202}\u{2203}\u{2205}\u{2207}\u{2208}\u{220b}\u{220f}"),
            ("math2", "\u{2211}\u{2212}\u{2213}\u{2215}\u{221a}\u{221d}\u{221e}\u{2220}"),
            ("supersub", "\u{2070}\u{00b9}\u{00b2}\u{00b3}\u{2074}\u{2080}\u{2081}\u{2082}\u{2083}"),
            ("geometric", "\u{25a1}\u{25a2}\u{25a3}\u{25aa}\u{25ac}\u{25ad}\u{25ae}\u{25b0}\u{25b2}"),
            ("blocks", "\u{2588}\u{2589}\u{258c}\u{258d}\u{2590}\u{2591}\u{2592}\u{2593}\u{25a0}"),
            ("shade-blocks", "\u{2596}\u{2597}\u{2598}\u{2599}\u{259a}\u{259b}\u{259c}\u{259d}\u{259e}\u{259f}"),
            ("box-half", "\u{2500}\u{2502}\u{250c}\u{2510}\u{2514}\u{2518}\u{251c}\u{2524}\u{253c}"),
            ("box-double", "\u{2550}\u{2551}\u{2554}\u{2557}\u{2560}\u{2563}\u{2566}\u{2569}\u{256d}"),
            ("box-light-heavy", "\u{2501}\u{2503}\u{250f}\u{2513}\u{250e}\u{2512}\u{253b}\u{2533}"),
            ("misc-technical", "\u{2300}\u{2301}\u{2302}\u{2303}\u{2304}\u{2305}\u{230b}\u{2312}\u{2313}"),
            ("powerline", "\u{e0b0}\u{e0b1}\u{e0b2}\u{e0b3} \u{e0a0}\u{e0a1} \u{e600}\u{e700}"),
            ("greek-cyrillic", "\u{3b1}\u{3b2}\u{3b3}\u{3b4}\u{3b5} \u{430}\u{431}\u{432}\u{433}\u{434} \u{391}\u{392}\u{410}\u{411}"),
            ("braille", "\u{2800}\u{2801}\u{2810}\u{283f}\u{28ff}\u{2880}"),
            ("yen-won-euro", "\u{00a5}\u{20a9}\u{20ac}\u{20bd}\u{20bd}\u{0a72}"),
        ],
    );

    g(
        "private",
        vec![
            ("bmp-pua", "\u{e000}\u{e001}\u{e0ff} \u{f000}\u{f001}\u{f8ff}"),
            ("pua-block", "\u{ee00}\u{ee01}\u{ee02}\u{ee03}\u{ee04}\u{ee05}\u{ee06}\u{ee07}"),
            ("astral-pua", "\u{f0000}\u{f0001}\u{ffffd} \u{100000}\u{10fffd}"),
            ("pua-mixed", "a\u{e100}b \u{65e5}\u{f100}\u{672c} \u{1f600}\u{e200}"),
            ("pua-wide-run", "\u{f101}\u{f102}\u{f103}\u{f104}\u{f105}\u{f106}"),
        ],
    );

    g(
        "astral",
        vec![
            ("mahjong", "\u{1f000}\u{1f001}\u{1f004}\u{1f019}\u{1f021}\u{1f02b}"),
            ("domino", "\u{1f030}\u{1f031}\u{1f032}\u{1f060}\u{1f061}"),
            ("playing-cards", "\u{1f0a0}\u{1f0a1}\u{1f0b0}\u{1f0c1}\u{1f0d0}\u{1f0e0}"),
            ("go-stones", "\u{1f004}\u{1f005} \u{4e00}\u{1f004}"),
            ("music", "\u{1d100}\u{1d107}\u{1d10b}\u{1d11e}\u{1d129}\u{1d165}"),
            ("ancient", "\u{10000}\u{10001}\u{10008} \u{13000}\u{13001} \u{10980}"),
            ("ext-b", "\u{20000}\u{20001}\u{2a6d5} \u{2a700}"),
            ("ext-f-g", "\u{2ceb9}\u{2ceb0} \u{2f800}\u{2f801}"),
            ("plane8", "\u{100801}\u{100802}\u{10080a}"),
            ("plane14", "\u{e0001}\u{e0020}\u{e007f}"),
            ("tally-dingbats", "\u{1f7f0}\u{1f7f1}\u{1cc0}\u{1cc1}\u{1cc4}"),
        ],
    );

    g(
        "unassigned",
        vec![
            ("gap-0378", "\u{378}\u{379}\u{380}\u{381} \u{382}\u{383}"),
            ("gap-05eb", "\u{5eb}\u{5ee}\u{5ef}\u{5f2}\u{5f3}"),
            ("gap-061d", "\u{61c}\u{61d}\u{61e} \u{7cb}\u{7cd}\u{860}\u{861}"),
            ("gap-1c89", "\u{c89}\u{1c89}\u{1c8a}\u{1c8b} \u{1cdf}"),
            ("gap-2b4c", "\u{2b4c}\u{2b04}\u{2b05}\u{2b06}\u{2b07}"),
            ("gap-f8ff", "\u{0378}\u{0a72}\u{0fb07}\u{19b00}"),
            ("gap-2fe0", "\u{2fe0}\u{2fe1}\u{2ff} \u{33ef}\u{33ef}"),
            ("gap-1ff000", "\u{ff000}\u{fffd}"),
            ("noncharacters", "\u{fdd0}\u{fdd1}\u{fdef} \u{fffe}\u{ffff} \u{1fffe}\u{1ffff} \u{10fffe}\u{10ffff}"),
        ],
    );

    g(
        "long",
        vec![
            ("word-400", "x"),
            ("wide-160", "\u{65e5}\u{672c}\u{8a9e}"),
            ("emoji-80", "\u{1f600}"),
            ("combining-200", "a\u{301}"),
            ("mixed-240", "\u{43f}\u{440}\u{438}1a\u{65e5}"),
        ],
    );

    g(
        "mixed",
        vec![
            ("wide-then-narrow", "\u{65e5}\u{672c}\u{8a9e}abc \u{ff21}\u{ff22}cd \u{1f600}z"),
            ("narrow-then-wide", "abc\u{65e5}\u{672c}\u{8a9e} \u{ff21}\u{ff22}cd"),
            ("cjk-zwj-rtl", "\u{65e5}\u{1f468}\u{200d}\u{1f469}\u{5d0}\u{430}"),
            ("combining-then-wide", "e\u{301}\u{302} \u{65e5}\u{8a9e} \u{1f600}\u{301}"),
            ("emoji-in-cyrillic", "\u{43f}\u{440}\u{438}\u{432}\u{435} \u{1f44d}\u{1f3fd} \u{43c}\u{438}\u{440}"),
            ("flags-in-text", "\u{1f1f7}\u{1f1fa} \u{440}\u{43e}\u{441}\u{441}\u{438}\u{44f} \u{1f1fa}\u{1f1f8} usa"),
            ("hangul-emoji-full", "\u{d55c}\u{ad6d}\u{c5b4}\u{1f600}\u{ff21}\u{ff22} \u{3164}"),
            ("nfd-in-cjk", "\u{65e5}e\u{301}\u{672c}\u{3042}\u{309d}"),
            ("zwsp-in-wide", "\u{65e5}\u{200b}\u{672c}\u{200b}\u{8a9e}"),
            ("bidi-in-wide", "\u{65e5}\u{200f}\u{5d0}\u{200e}\u{430}"),
            ("tail-wide", "abc \u{43f}\u{440}\u{438}\u{432}\u{435}\u{65e5}"),
            ("tail-emoji", "abc \u{43f}\u{440}\u{438}\u{432}\u{435}\u{1f600}"),
            ("tail-combining", "abc \u{43f}\u{440}\u{438}\u{432}\u{435}e\u{301}\u{302}"),
            ("tail-flag", "abc \u{1f1f7}\u{1f1fa}"),
            ("tail-zwj", "abc \u{1f468}\u{200d}\u{1f469}"),
            ("tail-vs16", "abc \u{2764}\u{fe0f}"),
            ("tail-nfd", "abc Cafe\u{301}\u{301}"),
            ("tail-fullwidth", "abc \u{ff21}\u{ff22}\u{ff23}"),
            ("tail-hangul-jamo", "abc \u{1112}\u{1161}\u{11ab}"),
            ("tail-pua", "abc \u{e100}\u{e101}"),
            ("tail-unassigned", "abc \u{378}\u{379}"),
            ("tail-nonchar", "abc \u{fffe}\u{10ffff}"),
            ("tail-ri-lone", "abc \u{1f1f7}"),
            ("tail-tag", "abc \u{1f3f4}\u{e0067}\u{e0073}"),
            ("tail-mixed-run", "abc \u{1f1f7}\u{1f1fa}\u{1f468}\u{200d}\u{1f469}\u{65e5}e\u{301}\u{200b}"),
        ],
    );

    g(
        "control",
        vec![
            ("nul", "a\0b \u{65e5}\0\u{672c}"),
            ("soh-stx", "a\u{1}b\u{2}c"),
            ("etb", "a\u{3}b\u{4}c\u{5}d"),
            ("eot-enq", "a\u{4}b\u{5}c\u{6}d"),
            ("bel", "hello\u{7}world \u{65e5}\u{7}\u{672c}"),
            ("backspace", "abcd\u{8}\u{8}\u{8}ef \u{430}\u{8}\u{431}"),
            ("ht", "a\tb\tc \u{65e5}\t\u{672c}"),
            ("ht-many", "a\t\t\t\t\t\t\t\t\t\tb"),
            ("vt", "a\u{b}b\u{b}\u{b}c"),
            ("ff", "a\u{c}b\u{c}c \u{430}\u{c}\u{431}"),
            ("cr", "abc\rdef \u{65e5}\r\u{672c}"),
            ("cr-only", "\r\r\r"),
            ("so-si", "a\u{e}b\u{f}c\u{e}\u{f}d"),
            ("esc-e", "a\u{1b}eb"),
            ("esc-m", "a\u{1b}Mb \u{65e5}\u{1b}D\u{672c}"),
            ("esc-n-o", "a\u{1b}Nb\u{1b}Oc"),
            ("esc-hash", "a\u{1b}#3b\u{1b}(Bc"),
            ("esc-final-3a", "a\u{1b}0\u{1b}<b"),
            ("del", "a\u{7f}b\u{7f}\u{7f}c \u{65e5}\u{7f}\u{672c}"),
            ("c0-run", "a\u{1}\u{2}\u{3}\u{4}\u{5}\u{6}\u{7}\u{8}b"),
            ("c0-blank-run", "\u{1}\u{2}\u{3}\u{4}\u{5}\u{6}\u{7}\u{8}\u{b}\u{c}\u{e}\u{f}"),
            ("nul-run", "\0\0\0a\0b\0"),
        ],
    );

    g(
        "vt100",
        vec![
            ("sgr", "\u{1b}[31mred\u{1b}[0m \u{1b}[1;32;44mwide\u{1b}[0m"),
            ("sgr-256", "\u{1b}[38;5;196mtext\u{1b}[0m \u{1b}[48;5;21mwide\u{1b}[0m"),
            ("sgr-rgb", "\u{1b}[38;2;255;0;128mcolor\u{1b}[0m"),
            ("erase-eol", "abc\u{1b}[Kdef\u{1b}[0Kghi\u{1b}[1Kjkl"),
            ("erase-display", "abc\u{1b}[Jdef\u{1b}[0Jghi\u{1b}[1Jjkl"),
            ("erase-line", "abc\u{1b}[2Kdef"),
            ("scroll-region", "a\u{1b}[1;3rb\u{1b}[2Jc\u{1b}[rd"),
            ("cursor-home", "\u{1b}[Habc\u{1b}[1;1Hdef"),
            ("cursor-abs", "abc\u{1b}[5;10Hdef"),
            ("cursor-fwd-back", "abc\u{1b}[3Cdef\u{1b}[2Gghi"),
            ("cursor-up-down", "abc\u{1b}[2Adef\u{1b}[1Fghi"),
            ("index-riln", "abc\u{1b}[133e\u{1b}[27X\u{1b}Yd"),
            ("tab-clear", "a\u{1b}[g b\u{1b}[\tb"),
            ("save-restore", "a\u{1b}[s b\u{1b}[u c\u{1b}7d\u{1b}8e"),
            ("mode-set", "a\u{1b}[?1hb\u{1b}[?25lc\u{1b}[?1049hd"),
            ("dec-priv", "\u{1b}[?1;2;3;4;7;12;25;1000hp \u{1b}[?1;25;1000lq"),
            ("alt-screen", "a\u{1b}[?1049hb\u{1b}[?1049lc"),
            ("mouse-modes", "a\u{1b}[?1000;1002;1006hb\u{1b}[?1003hc"),
            ("erase-scrollback", "a\u{1b}[3Jb"),
            ("title-osc", "\u{1b}]0;OWNED\u{7}a\u{1b}]2;TITLE\u{1b}\u{5c}b"),
            ("osc-hyperlink", "\u{1b}]8;;http://example.com\u{1b}\u{5c}link\u{1b}]8;;\u{1b}\u{5c}x"),
            ("osc-52", "\u{1b}]52;c;aGVsbG8=\u{7}a"),
            ("osc-color", "\u{1b}]11;?\u{7}a\u{1b}]10;#rgb:0000\u{1b}\\b"),
            ("da-status", "a\u{1b}[c b\u{1b}[0c c\u{1b}[5n d\u{1b}[6n"),
            ("decid", "a\u{1b}[Z b\u{1b}[0Z c"),
            ("dcs", "a\u{1b}P1;2q#3\u{1b}\u{5c}b"),
            ("dcs-sixel", "\u{1b}Pq\"1;1;60;60#0;2;0\u{1b}\\\u{1b}[?8001hu"),
            ("dcs-qu", "\u{1b}P0;qA\u{1b}\\\u{1b}[>0u b"),
            ("sos-pm-apc", "a\u{1b}PX\u{1b}\u{5c}b\u{1b}^Y\u{1b}\u{5c}c\u{1b}_Z\u{1b}\u{5c}d"),
            ("sgr-wide", "a\u{1b}[31m\u{65e5}\u{672c}\u{1b}[0mb"),
            ("unterminated-esc", "abc\u{1b}"),
            ("unterminated-csi", "abc\u{1b}[31"),
            ("unterminated-osc", "abc\u{1b}]0;TITLE"),
            ("csi-deep", "a\u{1b}[999999;999999Hb"),
            ("csi-private", "a\u{1b}[>1;c b\u{1b}[=64;64;64u"),
            ("repeat", "a\u{1b}[3bc \u{1b}[3;2e"),
            ("alignment", "a\u{1b}#8b\u{1b}[c"),
        ],
    );

    g(
        "c1",
        vec![
            ("c1-run", "a\u{80}\u{81}\u{82}\u{83}\u{84}\u{85}\u{86}\u{87}b"),
            ("c1-run2", "a\u{88}\u{89}\u{8a}\u{8b}\u{8c}\u{8d}\u{8e}\u{8f}b"),
            ("c1-run3", "a\u{90}\u{91}\u{92}\u{93}\u{94}\u{95}\u{96}\u{97}b"),
            ("c1-run4", "a\u{98}\u{99}\u{9a}\u{9b}\u{9c}\u{9d}\u{9e}\u{9f}b"),
            ("c1-nel", "abc\u{85}def \u{65e5}\u{85}\u{672c}"),
            ("c1-ssi", "a\u{93}b"),
            ("c1-csi", "abc\u{9b}Hdef\u{9b}2Jghi"),
            ("c1-osc", "abc\u{9d}]0;PWN\u{9c}def"),
            ("c1-dcs", "abc\u{90}1;2q#3\u{9c}def"),
            ("c1-apc-pm", "a\u{9f}Z\u{9c}b\u{9e}Y\u{9c}c"),
            ("c1-st", "a\u{1b}]0;x\u{9c}b\u{82}c"),
            ("c1-rsa-esa", "a\u{92}b\u{81}c\u{80}d"),
            ("c1-mixed-wide", "\u{65e5}\u{85}\u{672c}\u{9b}H\u{430}\u{9d}x"),
        ],
    );

    g(
        "misc",
        vec![
            ("lone-surrogate-text", "<DB80><DC00> \\u{D83D}\\u{DE00} \u{fffd}"),
            ("replacement", "\u{fffd}\u{fffd} \u{65e5}\u{fffd}\u{672c}"),
            ("mojibake", "\u{e2}\u{82}\u{ac} ÃƒÂ¢â‚¬â€” â€™"),
            ("ligatures", "\u{fb01}\u{fb02}\u{fb03} \u{32aa}\u{32ab} \u{fffb}\u{fffc}"),
            ("quotes-fullwidth", "echo \u{ff02}hi\u{ff02} \u{ff07}\u{ff02}"),
            ("shell-spoof", "rm \u{ff0d}\u{ff0d}r f /"),
            ("rightquote-file", "invoice\u{202c}gpj.exe \u{202e}exe\u{202c}pdf"),
            ("combining-fs", "re\u{20dd}sume\u{20dd} \u{65e5}\u{20e3}"),
            ("nbsp-runs", "a\u{a0}\u{a0}b\u{2007}c\u{202f}d\u{205f}e"),
            ("line-sep", "a\u{2028}b\u{2029}c"),
            ("hangul-narrow", "\u{1160}\u{3164}\u{ff73}\u{ff9f}"),
            ("variation-bare", "\u{fe00}\u{fe01}\u{fe0f}\u{fe0e}a"),
            ("vs-on-space", " \u{fe0f}  \u{fe0e} "),
            ("emoji-modifier-alone", "\u{1f3fb}\u{1f3ff}a"),
            ("regional-alone", "\u{1f1ff}\u{1f1ff}"),
            ("keycap-alone", "\u{20e3}a\u{fe0f}b"),
            ("zwj-alone", "\u{200d}\u{200d}\u{200d}"),
            ("combining-alone", "\u{300}\u{301}\u{302}a"),
            ("arabic-forms", "\u{fe70}\u{fe71}\u{fe72} \u{fe8e}\u{fe8f}\u{fe90}"),
            ("samaritan-mandaic", "\u{800}\u{801}\u{802} \u{840}\u{841}\u{842}"),
            ("ota-phagpa", "\u{16800}\u{16801} \u{16a70}\u{16a71}"),
            ("emoji-tag-order", "\u{1f3f4}\u{e0067}\u{e0073}\u{e0074}\u{e007f} \u{e0067}\u{e0073}\u{e0074}"),
        ],
    );

    let mut out = Vec::new();
    for (group, items) in groups {
        for (name, body) in items {
            let body = match group {
                // Класс «длинные токены» — единственная группа, где тело
                // заведомо шире окна: повтор здесь и есть проверка.
                "long" => match name {
                    "word-400" => "x".repeat(400),
                    "wide-160" => "\u{65e5}\u{672c}\u{8a9e}".repeat(160),
                    "emoji-80" => "\u{1f600}".repeat(80),
                    "combining-200" => format!("a\u{301}{}", "\u{301}".repeat(200)),
                    "mixed-240" => "\u{43f}\u{440}\u{438}1a\u{65e5}".repeat(24),
                    other => other.into(),
                },
                _ => body.into(),
            };
            out.push(Case {
                group,
                name,
                body,
            });
        }
    }
    out
}

/// Имена классов в порядке корпуса.
pub fn groups() -> Vec<&'static str> {
    let mut seen: Vec<&'static str> = Vec::new();
    for case in cases() {
        if !seen.contains(&case.group) {
            seen.push(case.group);
        }
    }
    seen
}

/// Классы, bodies которых не содержат VT-управляющих символов: расхождение на
/// них объяснимо шириной или переносом, но не поведением эмулятора.
pub fn printable_cases() -> Vec<Case> {
    cases()
        .into_iter()
        .filter(|c| c.body.chars().all(|ch| !ch.is_control()))
        .collect()
}

/// Классы, которые ОБЯЗАНЫ быть в прогоне: боевой путь тела сообщения.
pub fn control_groups() -> Vec<&'static str> {
    vec!["control", "vt100", "c1"]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_corpus_is_not_empty_and_groups_are_named() {
        let cases = cases();
        assert!(cases.len() > 150, "корпус должен быть исчерпывающим, есть {}", cases.len());
        let groups = groups();
        assert!(groups.len() >= 15, "классов кодовых точек мало: {groups:?}");
        for g in [
            "plain", "cjk", "wide", "emoji", "zwj", "flags", "combining", "nfd", "zerowidth",
            "bidi", "ambiguous", "private", "astral", "unassigned", "long", "mixed", "control",
            "vt100", "c1", "misc",
        ] {
            assert!(groups.contains(&g), "нет класса {g}");
        }
    }

    /// Корпус добавляется в буфер как ОДНО сообщение: перенос — отдельная
    /// проверяемая фаза, поэтому переводов строк в теле быть не должно.
    #[test]
    fn test_the_corpus_has_no_line_breaks() {
        for case in cases() {
            assert!(
                !case.body.contains('\n'),
                "{}/{} содержит перевод строки",
                case.group,
                case.name
            );
            assert!(!case.body.is_empty(), "{}/{} пустое", case.group, case.name);
        }
    }

    #[test]
    fn test_the_corpus_names_are_unique_within_group() {
        let mut seen: Vec<String> = Vec::new();
        for case in cases() {
            let key = format!("{}/{}", case.group, case.name);
            assert!(!seen.contains(&key), "дублируется метка {key}");
            seen.push(key);
        }
    }

    /// Класс `plain` обязан оставаться «обычным текстом»: если в него
    /// попадёт управляющий символ, прогон потеряет возможность отличить
    /// дефект ширины от дефекта эмулятора — а именно это и измеряется.
    #[test]
    fn test_the_plain_group_is_ordinary_text() {
        let all = cases();
        let plain: Vec<&Case> = all.iter().filter(|c| c.group == "plain").collect();
        assert!(!plain.is_empty());
        for case in plain {
            for ch in case.body.chars() {
                assert!(
                    !ch.is_control(),
                    "plain/{} содержит управляющий символ U+{:04X}",
                    case.name,
                    ch as u32
                );
            }
        }
    }

    /// Тело сообщения идёт в буфер как есть, и именно это проверяется: если
    /// кто-то «почистит» корпус, прогон станет самообманом.
    #[test]
    fn test_the_control_groups_keep_the_dangerous_bytes() {
        let mut joined = String::new();
        for case in cases().iter().filter(|c| control_groups().contains(&c.group)) {
            joined.push_str(&case.body);
        }
        for ch in ['\0', '\u{7}', '\u{8}', '\u{b}', '\u{c}', '\r', '\u{1b}', '\u{7f}', '\u{9b}', '\u{85}'] {
            assert!(joined.contains(ch), "в корпусе пропал U+{:02X}", ch as u32);
        }
        assert!(joined.contains("\u{1b}[2J"), "пропало стирание экрана");
        assert!(joined.contains("\u{1b}]0;"), "пропал OSC-заголовок");
        assert!(joined.contains("\u{1b}[?1049"), "пропал переход в alternate screen");
    }

    /// Маркер хвоста — то, по чему оракул отличает «съеден символ» от
    /// «сообщение не влезло».
    #[test]
    fn test_the_corpus_lines_carry_the_tail_marker() {
        for case in cases() {
            let body = case.body_with_tail(7);
            assert!(
                body.ends_with("07tail07end"),
                "{}/{}: маркер не в конце строки",
                case.group,
                case.name
            );
            assert!(
                body.contains(&format!("{}/{}", case.group, case.name)),
                "{}/{}: потерялась метка класса",
                case.group,
                case.name
            );
        }
    }

    /// Расхождения пишутся в журнал экранированными; экранированная копия не
    /// имеет права сама нести управляющие байты, иначе оракул испортит тот
    /// самый терминал, о котором докладывает.
    #[test]
    fn test_the_corpus_survives_escape_debug() {
        for case in cases() {
            let escaped: String = case.body.escape_debug().collect();
            assert!(
                !escaped.chars().any(|ch| ch.is_control()),
                "{}/{}: escape_debug оставил управляющий символ",
                case.group,
                case.name
            );
        }
    }

    /// Класс «длинное» обязан остаться длинным: если литерал съеден копипастой,
    /// проверка переноса молча исчезнет.
    #[test]
    fn test_the_long_group_is_actually_long() {
        let all = cases();
        let long: Vec<&Case> = all.iter().filter(|c| c.group == "long").collect();
        assert_eq!(long.len(), 5);
        for case in long {
            assert!(
                case.body.chars().count() >= 80,
                "long/{} короче 80 кодовых точек",
                case.name
            );
        }
    }

    /// Хвостовые кейсы — ядро симптома: подозрительная кодовая точка обязана
    /// стоять ПОСЛЕДНИМ символом тела, где пользователь и видит дыру.
    #[test]
    fn test_the_tail_cases_end_with_the_suspicious_char() {
        let mut checked = 0;
        for case in cases().iter().filter(|c| c.group == "mixed" && c.name.starts_with("tail-")) {
            let last = case.body.chars().last().unwrap();
            assert!(
                !last.is_ascii_alphanumeric(),
                "mixed/{}: хвост обычный — кейс бесполезен",
                case.name
            );
            checked += 1;
        }
        assert!(checked >= 15, "хвостовых кейсов мало: {checked}");
    }
}
