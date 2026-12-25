//! Read-only viewer for code and text files: line numbers, a tiny hand-written syntax highlighter, Ctrl+F find,
//! selectable text. Shown inside a document pane (see `docview`), so it shares its toolbar, detaching and reloading.
//!
//! Cheap by design: the text is kept once (tabs expanded, `\r` dropped) with a line index, only the visible rows are
//! tokenized and laid out, and their galleys are kept only while they stay on screen. The tokenizer knows comments,
//! strings, numbers and keywords per language family; no grammar crates.

use crate::platform::icon;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Galley, Key, Modifiers, RichText, Ui};

/// Files bigger than this open truncated.
pub const MAX_BYTES: usize = 5 * 1024 * 1024;
/// Longer lines are cut (when laid out) so one minified line can't cost a huge galley.
const MAX_LINE: usize = 2000;
const FONT: f32 = 13.0;
/// At most this many find hits are collected.
const MAX_HITS: usize = 50_000;

// ───────────────────────── loading ─────────────────────────

/// Bytes that are not text: a NUL, or many control characters (UTF-16 with a BOM is text).
pub fn looks_binary(head: &[u8]) -> bool {
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    if head.contains(&0) {
        return true;
    }
    let ctrl = head.iter().filter(|&&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C | 0x1B)).count();
    ctrl * 10 > head.len().max(1)
}

/// Text of a file's bytes: UTF-8 (BOM dropped, invalid bytes replaced) or UTF-16 with a BOM.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |be: bool| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    if bytes.starts_with(&[0xFF, 0xFE]) {
        utf16(false)
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        utf16(true)
    } else {
        String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)).into_owned()
    }
}

/// The text with `\r` dropped and tabs expanded to 4-column stops, plus the byte offset where each line starts
/// (and one past the end).
fn normalize(s: &str) -> (String, Vec<u32>) {
    let mut out = String::with_capacity(s.len());
    let mut starts = vec![0u32];
    let mut col = 0usize;
    for c in s.chars() {
        match c {
            '\r' => {}
            '\n' => {
                out.push('\n');
                starts.push(out.len() as u32);
                col = 0;
            }
            '\t' => {
                let n = 4 - col % 4;
                out.extend(std::iter::repeat_n(' ', n));
                col += n;
            }
            c => {
                out.push(c);
                col += 1;
            }
        }
    }
    if !out.ends_with('\n') {
        out.push('\n');
        starts.push(out.len() as u32);
    }
    (out, starts)
}

// ───────────────────────── tokenizer ─────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Plain,
    Keyword,
    Type,
    Str,
    Comment,
    Number,
}

/// A string delimiter: (open, close, may span lines, backslash escapes).
type Quote = (&'static str, &'static str, bool, bool);

pub struct Lang {
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static [Quote],
    keywords: &'static [&'static str],
    /// Keywords (and line comments such as `REM`) match in any case.
    ci: bool,
    /// Capitalised identifiers are types.
    types: bool,
    /// `$name` is a variable (shown like a type).
    dollar: bool,
    /// `-eq`, `-and`… are operators (PowerShell).
    dash_ops: bool,
    /// `'a` is a lifetime, not a character literal (Rust).
    lifetimes: bool,
}

const C_QUOTES: &[Quote] = &[("\"", "\"", false, true), ("'", "'", false, true)];
const JS_QUOTES: &[Quote] = &[("\"", "\"", false, true), ("'", "'", false, true), ("`", "`", true, true)];
const PY_QUOTES: &[Quote] = &[("\"\"\"", "\"\"\"", true, true), ("'''", "'''", true, true), ("\"", "\"", false, true), ("'", "'", false, true)];

static RUST: Lang = Lang {
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[("\"", "\"", true, true), ("'", "'", false, true)],
    keywords: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
    ],
    ci: false,
    types: true,
    dollar: false,
    dash_ops: false,
    lifetimes: true,
};

static C: Lang = Lang {
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: C_QUOTES,
    keywords: &[
        "auto", "bool", "break", "case", "catch", "char", "class", "const", "constexpr", "continue", "default", "define", "delete", "do", "double", "else", "endif", "enum", "explicit", "extern", "false", "float", "for", "goto", "if", "ifdef", "ifndef", "include", "inline", "int", "long", "namespace", "new", "nullptr", "operator", "override", "pragma", "private", "protected", "public", "register", "return", "short", "signed", "sizeof", "static", "struct", "switch", "template", "this", "throw", "true", "try", "typedef", "typename", "union", "unsigned", "using", "virtual", "void", "volatile", "while",
    ],
    ci: false,
    types: true,
    dollar: false,
    dash_ops: false,
    lifetimes: false,
};

/// C#, Java, Kotlin, Swift, Dart, Scala…
static CLIKE: Lang = Lang {
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[("\"\"\"", "\"\"\"", true, true), ("\"", "\"", false, true), ("'", "'", false, true)],
    keywords: &[
        "abstract", "as", "async", "await", "base", "bool", "boolean", "break", "byte", "case", "catch", "char", "class", "const", "continue", "decimal", "default", "do", "double", "else", "enum", "extends", "false", "final", "finally", "float", "for", "foreach", "fun", "func", "get", "if", "implements", "import", "in", "int", "interface", "internal", "is", "let", "long", "namespace", "new", "null", "object", "out", "override", "package", "private", "protected", "public", "readonly", "record", "ref", "return", "sealed", "set", "short", "static", "string", "struct", "super", "switch", "this", "throw", "throws", "true", "try", "typeof", "using", "val", "var", "virtual", "void", "when", "where", "while", "yield",
    ],
    ci: false,
    types: true,
    dollar: false,
    dash_ops: false,
    lifetimes: false,
};

static JS: Lang = Lang {
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: JS_QUOTES,
    keywords: &[
        "as", "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "declare", "default", "delete", "do", "else", "enum", "export", "extends", "false", "finally", "for", "from", "function", "if", "implements", "import", "in", "instanceof", "interface", "keyof", "let", "new", "null", "of", "private", "protected", "public", "readonly", "return", "static", "super", "switch", "this", "throw", "true", "try", "type", "typeof", "undefined", "var", "void", "while", "with", "yield",
    ],
    ci: false,
    types: true,
    dollar: false,
    dash_ops: false,
    lifetimes: false,
};

static GO: Lang = Lang {
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[("\"", "\"", false, true), ("'", "'", false, true), ("`", "`", true, false)],
    keywords: &[
        "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough", "false", "for", "func", "go", "goto", "if", "import", "interface", "map", "nil", "package", "range", "return", "select", "struct", "switch", "true", "type", "var",
    ],
    ci: false,
    types: true,
    dollar: false,
    dash_ops: false,
    lifetimes: false,
};

static PY: Lang = Lang {
    line: &["#"],
    block: None,
    quotes: PY_QUOTES,
    keywords: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "self", "try", "while", "with", "yield",
    ],
    ci: false,
    types: true,
    dollar: false,
    dash_ops: false,
    lifetimes: false,
};

static PS: Lang = Lang {
    line: &["#"],
    block: Some(("<#", "#>")),
    quotes: &[("@\"", "\"@", true, false), ("@'", "'@", true, false), ("\"", "\"", true, false), ("'", "'", true, false)],
    keywords: &[
        "$false", "$null", "$true", "-and", "-band", "-bor", "-contains", "-eq", "-ge", "-gt", "-in", "-is", "-isnot", "-join", "-le", "-like", "-lt", "-match", "-ne", "-not", "-notcontains", "-notin", "-notlike", "-notmatch", "-or", "-replace", "-split", "-xor", "begin", "break", "catch", "class", "continue", "do", "else", "elseif", "end", "enum", "exit", "filter", "finally", "for", "foreach", "function", "if", "in", "param", "process", "return", "switch", "throw", "trap", "try", "until", "using", "while",
    ],
    ci: true,
    types: false,
    dollar: true,
    dash_ops: true,
    lifetimes: false,
};

static SH: Lang = Lang {
    line: &["#"],
    block: None,
    quotes: &[("\"", "\"", true, true), ("'", "'", true, false)],
    keywords: &["case", "do", "done", "echo", "elif", "else", "esac", "exit", "export", "fi", "for", "function", "if", "in", "local", "return", "then", "until", "while"],
    ci: false,
    types: false,
    dollar: true,
    dash_ops: false,
    lifetimes: false,
};

static SQL: Lang = Lang {
    line: &["--"],
    block: Some(("/*", "*/")),
    quotes: &[("'", "'", true, false), ("\"", "\"", false, false)],
    keywords: &[
        "add", "all", "alter", "and", "as", "asc", "begin", "between", "by", "case", "commit", "create", "default", "delete", "desc", "distinct", "drop", "else", "end", "exists", "foreign", "from", "group", "having", "in", "index", "inner", "insert", "into", "is", "join", "key", "left", "like", "limit", "not", "null", "on", "or", "order", "outer", "primary", "references", "right", "select", "set", "table", "then", "union", "unique", "update", "values", "view", "when", "where", "with",
    ],
    ci: true,
    types: false,
    dollar: false,
    dash_ops: false,
    lifetimes: false,
};

static CSS: Lang = Lang { line: &[], block: Some(("/*", "*/")), quotes: C_QUOTES, keywords: &["!important"], ci: false, types: false, dollar: false, dash_ops: false, lifetimes: false };

static JSON: Lang = Lang { line: &["//"], block: Some(("/*", "*/")), quotes: &[("\"", "\"", false, true)], keywords: &["false", "null", "true"], ci: false, types: false, dollar: false, dash_ops: false, lifetimes: false };

/// TOML, INI, .conf, .properties…
static CONF: Lang = Lang { line: &["#", ";"], block: None, quotes: PY_QUOTES, keywords: &["false", "true"], ci: false, types: false, dollar: false, dash_ops: false, lifetimes: false };

static YAML: Lang = Lang { line: &["#"], block: None, quotes: C_QUOTES, keywords: &["false", "no", "null", "true", "yes", "~"], ci: false, types: false, dollar: false, dash_ops: false, lifetimes: false };

/// Makefiles, Dockerfiles, CMake, .gitignore…: just `#` comments, strings and a few words.
static HASH: Lang = Lang {
    line: &["#"],
    block: None,
    quotes: C_QUOTES,
    keywords: &["add", "arg", "cmd", "copy", "entrypoint", "env", "expose", "from", "label", "run", "user", "volume", "workdir", "if", "else", "endif", "include", "set", "function", "endfunction", "foreach", "endforeach"],
    ci: true,
    types: false,
    dollar: true,
    dash_ops: false,
    lifetimes: false,
};

static LUA: Lang = Lang {
    line: &["--"],
    block: None,
    quotes: C_QUOTES,
    keywords: &["and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while"],
    ci: false,
    types: false,
    dollar: false,
    dash_ops: false,
    lifetimes: false,
};

static BAT: Lang = Lang {
    line: &["rem ", "::"],
    block: None,
    quotes: &[("\"", "\"", false, false)],
    keywords: &["call", "do", "echo", "else", "endlocal", "errorlevel", "exist", "exit", "for", "goto", "if", "in", "not", "set", "setlocal", "shift"],
    ci: true,
    types: false,
    dollar: false,
    dash_ops: false,
    lifetimes: false,
};

static XML: Lang = Lang { line: &[], block: Some(("<!--", "-->")), quotes: &[("\"", "\"", true, false)], keywords: &[], ci: false, types: false, dollar: false, dash_ops: false, lifetimes: false };

/// The language family of a file, by extension (or name); None for plain text.
pub fn lang_for(path: &Path) -> Option<&'static Lang> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => &RUST,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ino" | "m" | "mm" | "glsl" | "hlsl" | "frag" | "vert" | "shader" => &C,
        "cs" | "java" | "kt" | "kts" | "scala" | "swift" | "dart" | "groovy" | "gradle" | "fs" | "zig" | "v" | "sv" => &CLIKE,
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "vue" | "svelte" => &JS,
        "go" => &GO,
        "py" | "pyw" | "pyi" | "pyx" | "gd" | "nim" | "r" | "jl" | "rb" | "pl" | "pm" | "ex" | "exs" => &PY,
        "ps1" | "psm1" | "psd1" => &PS,
        "sh" | "bash" | "zsh" | "fish" | "ksh" => &SH,
        "sql" => &SQL,
        "css" | "scss" | "sass" | "less" => &CSS,
        "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "geojson" | "babelrc" | "eslintrc" => &JSON,
        "toml" | "ini" | "cfg" | "conf" | "properties" | "editorconfig" | "gitconfig" | "env" | "lock" => &CONF,
        "yaml" | "yml" => &YAML,
        "lua" => &LUA,
        "bat" | "cmd" => &BAT,
        "xml" | "svg" | "xaml" | "csproj" | "vbproj" | "fsproj" | "vcxproj" | "props" | "targets" | "resx" | "plist" | "config" | "manifest" | "nuspec" | "wxs" => &XML,
        "mk" | "cmake" | "dockerfile" | "gitignore" | "gitattributes" | "dockerignore" | "npmignore" | "tf" | "hcl" | "nix" => &HASH,
        _ => match name.as_str() {
            "makefile" | "gnumakefile" | "dockerfile" | "containerfile" | "cmakelists.txt" | ".gitignore" | ".gitattributes" | ".dockerignore" | "requirements.txt" | "procfile" => &HASH,
            ".env" | ".editorconfig" | ".gitconfig" | ".npmrc" => &CONF,
            _ => return None,
        },
    })
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn at(b: &[u8], i: usize, s: &str, ci: bool) -> bool {
    let s = s.as_bytes();
    b.len() >= i + s.len() && if ci { b[i..i + s.len()].eq_ignore_ascii_case(s) } else { &b[i..i + s.len()] == s }
}

fn find_from(b: &[u8], from: usize, s: &str) -> Option<usize> {
    let s = s.as_bytes();
    (from..=b.len().saturating_sub(s.len())).find(|&j| b.len() >= j + s.len() && &b[j..j + s.len()] == s)
}

/// End (exclusive) of a string whose body starts at `from`, or None if it runs past the line.
fn close_quote(b: &[u8], from: usize, q: &Quote) -> Option<usize> {
    let mut j = from;
    while j < b.len() {
        if q.3 && b[j] == b'\\' {
            j += 2;
            continue;
        }
        if at(b, j, q.1, false) {
            return Some(j + q.1.len());
        }
        j += 1;
    }
    None
}

/// Tokenizer state at a line boundary: 0 normal, 1 inside a block comment, 2 + i inside `lang.quotes[i]`.
pub type State = u8;

/// Highlight one line that starts in `state`: non-plain spans (byte ranges) go to `out` (when given; without it only
/// the state is tracked, which skips keyword lookups). Returns the state the next line starts in.
pub fn tokenize(lang: &Lang, line: &str, state: State, mut out: Option<&mut Vec<(usize, usize, Kind)>>) -> State {
    let b = line.as_bytes();
    let n = b.len();
    let emit = out.is_some();
    macro_rules! push {
        ($s:expr, $e:expr, $k:expr) => {{
            let (s, e) = ($s, $e);
            if let Some(o) = out.as_deref_mut() {
                if e > s {
                    o.push((s, e, $k));
                }
            }
        }};
    }
    let mut i = 0;
    if state == 1 {
        let close = lang.block.map_or("*/", |b| b.1);
        match find_from(b, 0, close) {
            Some(p) => {
                i = p + close.len();
                push!(0, i, Kind::Comment);
            }
            None => {
                push!(0, n, Kind::Comment);
                return 1;
            }
        }
    } else if state >= 2 {
        let Some(q) = lang.quotes.get(state as usize - 2) else { return 0 };
        match close_quote(b, 0, q) {
            Some(e) => {
                push!(0, e, Kind::Str);
                i = e;
            }
            None => {
                push!(0, n, Kind::Str);
                return state;
            }
        }
    }
    while i < n {
        let c = b[i];
        if let Some((open, close)) = lang.block {
            if at(b, i, open, false) {
                match find_from(b, i + open.len(), close) {
                    Some(p) => {
                        push!(i, p + close.len(), Kind::Comment);
                        i = p + close.len();
                        continue;
                    }
                    None => {
                        push!(i, n, Kind::Comment);
                        return 1;
                    }
                }
            }
        }
        if lang.line.iter().any(|l| at(b, i, l, lang.ci)) && (i == 0 || !is_ident(b[i - 1]) || !is_ident(l_first(lang, b, i))) {
            push!(i, n, Kind::Comment);
            return 0;
        }
        if let Some(qi) = lang.quotes.iter().position(|q| at(b, i, q.0, false)) {
            let q = &lang.quotes[qi];
            let lifetime = lang.lifetimes && q.0 == "'" && i + 1 < n && is_ident_start(b[i + 1]) && !(i + 2 < n && b[i + 2] == b'\'');
            if !lifetime {
                match close_quote(b, i + q.0.len(), q) {
                    Some(e) => {
                        push!(i, e, Kind::Str);
                        i = e;
                    }
                    None => {
                        push!(i, n, Kind::Str);
                        return if q.2 { 2 + qi as u8 } else { 0 };
                    }
                }
                continue;
            }
        }
        let word_start = i == 0 || !is_ident(b[i - 1]);
        if c.is_ascii_digit() && word_start {
            let s = i;
            i += 1;
            while i < n && (is_ident(b[i]) || (b[i] == b'.' && i + 1 < n && b[i + 1].is_ascii_digit())) {
                i += 1;
            }
            push!(s, i, Kind::Number);
            continue;
        }
        let dollar = lang.dollar && c == b'$' && i + 1 < n && (is_ident_start(b[i + 1]) || b[i + 1] == b'{');
        let dash = lang.dash_ops && c == b'-' && i + 1 < n && b[i + 1].is_ascii_alphabetic() && (i == 0 || b[i - 1] == b' ' || b[i - 1] == b'(');
        let bang = c == b'!' && i + 1 < n && b[i + 1].is_ascii_alphabetic() && lang.keywords.first() == Some(&"!important");
        if is_ident_start(c) || dollar || dash || bang {
            let s = i;
            i += 1;
            while i < n && (is_ident(b[i]) || (dollar && matches!(b[i], b'{' | b'}' | b':'))) {
                i += 1;
            }
            if emit {
                let w = &line[s..i];
                let kw = if lang.ci { lang.keywords.iter().any(|k| k.eq_ignore_ascii_case(w)) } else { lang.keywords.contains(&w) };
                let kind = if kw {
                    Kind::Keyword
                } else if dollar || (lang.types && c.is_ascii_uppercase()) {
                    Kind::Type
                } else {
                    Kind::Plain
                };
                if kind != Kind::Plain {
                    push!(s, i, kind);
                }
            }
            continue;
        }
        i += 1;
    }
    0
}

/// First byte of the line comment marker matching at `i` (word-like markers such as `REM` need a word boundary).
fn l_first(lang: &Lang, b: &[u8], i: usize) -> u8 {
    lang.line.iter().find(|l| at(b, i, l, lang.ci)).map_or(b' ', |l| l.as_bytes()[0])
}

fn color(k: Kind) -> Color32 {
    match k {
        Kind::Plain => Color32::from_rgb(212, 212, 212),
        Kind::Keyword => Color32::from_rgb(197, 134, 192),
        Kind::Type => Color32::from_rgb(78, 201, 176),
        Kind::Str => Color32::from_rgb(206, 145, 120),
        Kind::Comment => Color32::from_rgb(106, 153, 85),
        Kind::Number => Color32::from_rgb(181, 206, 168),
    }
}

// ───────────────────────── find ─────────────────────────

/// Byte offsets of `needle` (already lowercase ASCII-wise) in `hay`, ignoring ASCII case.
fn find_ci(hay: &[u8], needle: &[u8], out: &mut Vec<usize>, cap: usize) {
    if needle.is_empty() || hay.len() < needle.len() {
        return;
    }
    let first = needle[0];
    let mut i = 0;
    while i + needle.len() <= hay.len() && out.len() < cap {
        if hay[i].to_ascii_lowercase() == first && hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
}

#[derive(Default)]
struct Find {
    open: bool,
    query: String,
    /// (line, start, end): byte range within the line.
    hits: Vec<(u32, u32, u32)>,
    current: usize,
    /// Scroll so this hit is visible (set when the current hit changes).
    reveal: bool,
    focus: bool,
}

// ───────────────────────── the viewer ─────────────────────────

pub struct Code {
    text: String,
    /// Byte offset of each line's start, plus one past the end.
    starts: Vec<u32>,
    /// Tokenizer state at the start of each line (empty without a language, or when nothing spans lines).
    states: Vec<State>,
    lang: Option<&'static Lang>,
    /// Characters in the longest (capped) line, for the horizontal scroll range.
    widest: usize,
    /// The file was larger than `MAX_BYTES`: only the start is shown. Holds the file's size.
    pub truncated: Option<u64>,
    pub binary: bool,
    find: Find,
    /// Laid-out visible lines; dropped once they scroll away. Keyed by line, valid for `cache_key`.
    galleys: HashMap<usize, Arc<Galley>>,
    cache_key: (u32, usize),
    find_gen: usize,
    /// Horizontal scroll offset last frame.
    view_x: f32,
    /// Shown at least once. The first frame doesn't stick to the end: a file opens at its top, and afterwards
    /// follows its end (a growing log) only while scrolled there.
    started: bool,
    /// The scroll area's id when last shown.
    area: egui::Id,
}

impl Code {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let f = std::fs::File::open(path)?;
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        let mut bytes = Vec::with_capacity((size as usize).min(MAX_BYTES + 1));
        f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        let mut c = Self {
            text: String::new(),
            starts: vec![0],
            states: Vec::new(),
            lang: lang_for(path),
            widest: 0,
            truncated: None,
            binary: false,
            find: Find::default(),
            galleys: HashMap::new(),
            cache_key: (0, 0),
            find_gen: 0,
            view_x: 0.0,
            started: false,
            area: egui::Id::NULL,
        };
        if looks_binary(&bytes[..bytes.len().min(8192)]) {
            c.binary = true;
            return Ok(c);
        }
        if bytes.len() > MAX_BYTES {
            bytes.truncate(MAX_BYTES);
            // Cut at the last full line (and never inside a UTF-8 sequence).
            if let Some(p) = bytes.iter().rposition(|&b| b == b'\n') {
                bytes.truncate(p + 1);
            }
            c.truncated = Some(size.max(MAX_BYTES as u64 + 1));
        }
        let (text, starts) = normalize(&decode(&bytes));
        drop(bytes);
        c.text = text;
        c.starts = starts;
        c.widest = (0..c.lines()).map(|i| c.line(i).len().min(MAX_LINE + 1)).max().unwrap_or(0);
        if let Some(lang) = c.lang {
            // Only needed when something can span lines.
            if lang.block.is_some() || lang.quotes.iter().any(|q| q.2) {
                let mut st = 0;
                let mut states = Vec::with_capacity(c.lines());
                for i in 0..c.lines() {
                    states.push(st);
                    st = tokenize(lang, c.line(i), st, None);
                }
                c.states = states;
            }
        }
        Ok(c)
    }

    /// Keep the find bar (and its query) and the scroll behaviour of the previous load.
    pub fn adopt_find(&mut self, old: &mut Code) {
        self.find = std::mem::take(&mut old.find);
        self.started = old.started;
        self.area = old.area;
        self.find.reveal = false;
        self.search();
    }

    pub fn lines(&self) -> usize {
        self.starts.len() - 1
    }

    /// Line `i` without its newline.
    pub fn line(&self, i: usize) -> &str {
        &self.text[self.starts[i] as usize..self.starts[i + 1] as usize - 1]
    }

    fn search(&mut self) {
        self.find.hits.clear();
        self.find_gen += 1;
        let q = self.find.query.to_ascii_lowercase();
        if q.is_empty() {
            return;
        }
        let mut at = Vec::new();
        find_ci(self.text.as_bytes(), q.as_bytes(), &mut at, MAX_HITS);
        // Offsets → (line, start, end); a hit never spans a newline unless the query has one (it can't: single line).
        let mut line = 0usize;
        for p in at {
            while self.starts[line + 1] as usize <= p {
                line += 1;
            }
            let s = p - self.starts[line] as usize;
            self.find.hits.push((line as u32, s as u32, (s + q.len()) as u32));
        }
        self.find.current = self.find.current.min(self.find.hits.len().saturating_sub(1));
    }

    fn step(&mut self, delta: isize) {
        let n = self.find.hits.len();
        if n > 0 {
            self.find.current = (self.find.current as isize + delta).rem_euclid(n as isize) as usize;
            self.find.reveal = true;
            self.find_gen += 1;
        }
    }

    /// The laid-out line `i`, highlighted, with find hits marked.
    fn job(&self, i: usize, font: &FontId) -> LayoutJob {
        let full = self.line(i);
        let cut = if full.len() > MAX_LINE { (0..=MAX_LINE).rev().find(|&k| full.is_char_boundary(k)).unwrap_or(0) } else { full.len() };
        let line = &full[..cut];
        let mut spans = Vec::new();
        if let Some(lang) = self.lang {
            tokenize(lang, line, self.states.get(i).copied().unwrap_or(0), Some(&mut spans));
        }
        // Colour segments covering the whole line.
        let mut segs: Vec<(usize, usize, Color32, Color32)> = Vec::with_capacity(spans.len() * 2 + 1);
        let mut pos = 0;
        for (s, e, k) in spans {
            if s > pos {
                segs.push((pos, s, color(Kind::Plain), Color32::TRANSPARENT));
            }
            segs.push((s, e, color(k), Color32::TRANSPARENT));
            pos = e;
        }
        if pos < line.len() || segs.is_empty() {
            segs.push((pos, line.len(), color(Kind::Plain), Color32::TRANSPARENT));
        }
        // Find hits on this line get a background (the current one brighter).
        let first = self.find.hits.partition_point(|h| (h.0 as usize) < i);
        for (k, h) in self.find.hits[first..].iter().enumerate().take_while(|(_, h)| h.0 as usize == i) {
            let bg = if first + k == self.find.current { Color32::from_rgb(160, 110, 20) } else { Color32::from_rgb(80, 70, 30) };
            mark(&mut segs, h.1 as usize, (h.2 as usize).min(line.len()), bg);
        }
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        for (s, e, fg, bg) in segs {
            if e > s || line.is_empty() {
                job.append(&line[s..e], 0.0, TextFormat { font_id: font.clone(), color: fg, background: bg, ..Default::default() });
            }
        }
        if cut < full.len() {
            job.append("  … (line cut)", 0.0, TextFormat { font_id: font.clone(), color: Color32::from_gray(110), ..Default::default() });
        }
        job
    }

    /// The text area (and the find bar when open), filling `ui`. `focused`: the pane has the keyboard.
    pub fn show(&mut self, ui: &mut Ui, id: egui::Id, focused: bool) {
        if self.binary {
            ui.add_space(8.0);
            ui.label(RichText::new("This looks like a binary file, so it isn't shown here.").color(Color32::from_gray(210)));
            ui.label(RichText::new("↗ opens it with its default app.").weak());
            return;
        }
        if let Some(size) = self.truncated {
            ui.label(RichText::new(format!("{} Large file ({:.1} MB): showing the first {} MB.", icon::INFO, size as f64 / 1048576.0, MAX_BYTES >> 20)).small().weak());
        }
        let edit_id = id.with("find");
        // Not while another text field (the notes, a tab name) has the keyboard.
        let free = ui.memory(|m| m.focused().is_none_or(|f| f == edit_id));
        if focused && free && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            self.find.open = true;
            self.find.focus = true;
        }
        if self.find.open {
            self.find_bar(ui, edit_id);
        }
        let font = FontId::monospace(FONT);
        let (row_h, char_w) = ui.fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, '0')));
        let n = self.lines();
        let digits = n.to_string().len().max(3);
        let gutter = digits as f32 * char_w + 14.0;
        let key = (ui.ctx().pixels_per_point().to_bits(), self.find_gen);
        if key != self.cache_key {
            self.galleys.clear();
            self.cache_key = key;
        }
        // Revealing a find hit must not be undone by sticking to the end.
        let reveal = std::mem::take(&mut self.find.reveal);
        // Shown somewhere new (popped out / docked): a fresh scroll area, which must not start stuck to the end.
        let area = ui.make_persistent_id(id);
        if area != self.area {
            self.area = area;
            self.started = false;
        }
        let mut sa = egui::ScrollArea::both().id_salt(id).auto_shrink([false, false]).stick_to_bottom(self.started && !reveal);
        self.started = true;
        if reveal {
            if let Some(&(line, s, _)) = self.find.hits.get(self.find.current) {
                let view = ui.available_size();
                sa = sa.vertical_scroll_offset((line as f32 * row_h - view.y / 3.0).max(0.0));
                let x = gutter + s as f32 * char_w;
                let off = self.view_x;
                if x < off + gutter || x > off + view.x - 60.0 {
                    sa = sa.horizontal_scroll_offset((x - view.x / 3.0).max(0.0));
                }
            }
        }
        let gutter_col = Color32::from_gray(95);
        let mut shown = (0, 0);
        ui.spacing_mut().item_spacing.y = 0.0;
        sa.show_rows(ui, row_h, n, |ui, range| {
            ui.set_min_width(gutter + self.widest as f32 * char_w + 24.0);
            shown = (range.start, range.end);
            self.view_x = ui.clip_rect().left() - ui.max_rect().left();
            for i in range {
                let galley = match self.galleys.get(&i) {
                    Some(g) => g.clone(),
                    None => {
                        let job = self.job(i, &font);
                        let g = ui.fonts_mut(|f| f.layout_job(job));
                        self.galleys.insert(i, g.clone());
                        g
                    }
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let (r, _) = ui.allocate_exact_size(egui::vec2(gutter, row_h), egui::Sense::hover());
                    ui.painter().text(egui::pos2(r.right() - 10.0, r.center().y), egui::Align2::RIGHT_CENTER, (i + 1).to_string(), font.clone(), gutter_col);
                    ui.add(egui::Label::new(galley).selectable(true).wrap_mode(egui::TextWrapMode::Extend));
                });
            }
        });
        // Only what is on screen stays laid out.
        if self.galleys.len() > shown.1 - shown.0 {
            self.galleys.retain(|i, _| (shown.0..shown.1).contains(i));
        }
    }

    fn find_bar(&mut self, ui: &mut Ui, edit_id: egui::Id) {
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Find").small().weak());
            let r = ui.add(egui::TextEdit::singleline(&mut self.find.query).id(edit_id).desired_width(180.0).hint_text("text…"));
            if std::mem::take(&mut self.find.focus) {
                r.request_focus();
            }
            if r.changed() {
                self.find.current = 0;
                self.search();
                self.find.reveal = true;
            }
            let (enter, shift, esc, f3) = ui.input(|i| (i.key_pressed(Key::Enter), i.modifiers.shift, i.key_pressed(Key::Escape), i.key_pressed(Key::F3)));
            if (r.lost_focus() && enter) || (r.has_focus() && f3) {
                self.step(if shift { -1 } else { 1 });
                r.request_focus();
            }
            if (r.lost_focus() || r.has_focus()) && esc {
                close = true;
            }
            let n = self.find.hits.len();
            let label = if self.find.query.is_empty() {
                String::new()
            } else if n == 0 {
                "no matches".into()
            } else {
                format!("{}/{}{}", self.find.current + 1, n, if n >= MAX_HITS { "+" } else { "" })
            };
            ui.label(RichText::new(label).small().color(if n == 0 && !self.find.query.is_empty() { Color32::LIGHT_RED } else { Color32::from_gray(170) }));
            if ui.small_button("▲").on_hover_text("Previous (Shift+Enter)").clicked() {
                self.step(-1);
            }
            if ui.small_button("▼").on_hover_text("Next (Enter)").clicked() {
                self.step(1);
            }
            if ui.small_button(icon::CLOSE).on_hover_text("Close (Esc)").clicked() {
                close = true;
            }
        });
        if close {
            self.find.open = false;
            self.find.query.clear();
            self.search();
        }
    }
}

/// Give bytes `s..e` of the line the background `bg`, splitting segments at the edges.
fn mark(segs: &mut Vec<(usize, usize, Color32, Color32)>, s: usize, e: usize, bg: Color32) {
    if s >= e {
        return;
    }
    let mut out = Vec::with_capacity(segs.len() + 2);
    for &(a, b, fg, old) in segs.iter() {
        if b <= s || a >= e {
            out.push((a, b, fg, old));
            continue;
        }
        if a < s {
            out.push((a, s, fg, old));
        }
        out.push((a.max(s), b.min(e), fg, bg));
        if b > e {
            out.push((e, b, fg, old));
        }
    }
    *segs = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(lang: &Lang, line: &str) -> Vec<(&'static str, String)> {
        let mut v = Vec::new();
        tokenize(lang, line, 0, Some(&mut v));
        v.into_iter()
            .map(|(s, e, k)| {
                let name = match k {
                    Kind::Plain => "plain",
                    Kind::Keyword => "kw",
                    Kind::Type => "type",
                    Kind::Str => "str",
                    Kind::Comment => "com",
                    Kind::Number => "num",
                };
                (name, line[s..e].to_string())
            })
            .collect()
    }

    fn t(k: &'static str, s: &str) -> (&'static str, String) {
        (k, s.to_string())
    }

    #[test]
    fn rust_tokens() {
        assert_eq!(
            toks(&RUST, r#"pub fn f<'a>(x: &'a str) -> Vec<u8> { let c = 'x'; "a\"b" // done"#),
            vec![t("kw", "pub"), t("kw", "fn"), t("type", "Vec"), t("kw", "let"), t("str", "'x'"), t("str", r#""a\"b""#), t("com", "// done")]
        );
        assert_eq!(toks(&RUST, "let n = 0x1F + 3.5e2 + x1;"), vec![t("kw", "let"), t("num", "0x1F"), t("num", "3.5e2")]);
        assert_eq!(toks(&RUST, "for i in 0..10 {}"), vec![t("kw", "for"), t("kw", "in"), t("num", "0"), t("num", "10")]);
    }

    #[test]
    fn block_comments_and_strings_span_lines() {
        let mut v = Vec::new();
        let st = tokenize(&C, "int a; /* start", 0, Some(&mut v));
        assert_eq!(st, 1);
        assert_eq!(toks(&C, "int a; /* start").last().unwrap(), &t("com", "/* start"));
        let mut v = Vec::new();
        assert_eq!(tokenize(&C, "still */ int b;", 1, Some(&mut v)), 0);
        assert_eq!(v[0], (0, 8, Kind::Comment));
        assert_eq!(v[1].2, Kind::Keyword);
        // Python triple quotes carry over; a plain C string does not.
        let st = tokenize(&PY, "s = \"\"\"doc", 0, None);
        assert_eq!(st, 2);
        assert_eq!(tokenize(&PY, "more\"\"\" + 1", st, None), 0);
        assert_eq!(tokenize(&C, "char *s = \"open", 0, None), 0);
        // The state pass (no output) agrees with the highlighting pass.
        assert_eq!(tokenize(&JS, "const t = `a", 0, None), tokenize(&JS, "const t = `a", 0, Some(&mut Vec::new())));
    }

    #[test]
    fn other_families() {
        assert_eq!(toks(&PY, "def f(self): return None  # x"), vec![t("kw", "def"), t("kw", "self"), t("kw", "return"), t("kw", "None"), t("com", "# x")]);
        assert_eq!(
            toks(&PS, "if ($Name -EQ 'x') { Write-Host $true } <# c #>"),
            vec![t("kw", "if"), t("type", "$Name"), t("kw", "-EQ"), t("str", "'x'"), t("kw", "$true"), t("com", "<# c #>")]
        );
        assert_eq!(toks(&JSON, r#"{"a": [1, true, null]}"#), vec![t("str", "\"a\""), t("num", "1"), t("kw", "true"), t("kw", "null")]);
        assert_eq!(toks(&SQL, "SELECT * FROM t -- all"), vec![t("kw", "SELECT"), t("kw", "FROM"), t("com", "-- all")]);
        assert_eq!(toks(&BAT, "REM hello"), vec![t("com", "REM hello")]);
        assert_eq!(toks(&BAT, "set premium=1"), vec![t("kw", "set"), t("num", "1")]);
        assert_eq!(toks(&CSS, "a { color: #fff !important; } /* c */"), vec![t("kw", "!important"), t("com", "/* c */")]);
        assert_eq!(toks(&CONF, "[x]\nname = \"v\" # c").len(), 2);
    }

    #[test]
    fn languages_by_extension() {
        assert!(std::ptr::eq(lang_for(Path::new("a/main.RS")).unwrap(), &RUST));
        assert!(std::ptr::eq(lang_for(Path::new("x.tsx")).unwrap(), &JS));
        assert!(std::ptr::eq(lang_for(Path::new("Makefile")).unwrap(), &HASH));
        assert!(lang_for(Path::new("notes.txt")).is_none());
        assert!(lang_for(Path::new("LICENSE")).is_none());
    }

    #[test]
    fn binary_detection() {
        assert!(!looks_binary(b"fn main() {}\n\tok\r\n"));
        assert!(!looks_binary(b""));
        assert!(looks_binary(b"MZ\x90\x00\x03\x00"));
        assert!(looks_binary(&[0x89, b'P', b'N', b'G', 1, 2, 3, 4, 5, 6, 7, 8]));
        assert!(!looks_binary(&[0xFF, 0xFE, b'a', 0, b'b', 0]));
        assert!(!looks_binary("héllo wörld".as_bytes()));
    }

    #[test]
    fn decoding_and_normalising() {
        assert_eq!(decode(&[0xEF, 0xBB, 0xBF, b'h', b'i']), "hi");
        assert_eq!(decode(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
        let (t, s) = normalize("a\tb\r\nxx\tc\n\nlast");
        assert_eq!(t, "a   b\nxx  c\n\nlast\n");
        assert_eq!(s, vec![0, 6, 12, 13, 18]);
    }

    #[test]
    fn loads_files_and_finds_text() {
        let dir = std::env::temp_dir().join(format!("scuttle-codeview-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.rs");
        std::fs::write(&p, "/* head\n still */\nfn main() {\n    let Foo = 1; // foo\n}\n").unwrap();
        let mut c = Code::load(&p).unwrap();
        assert_eq!(c.lines(), 5);
        assert_eq!(c.states, vec![0, 1, 0, 0, 0]);
        assert_eq!(c.line(3), "    let Foo = 1; // foo");
        c.find.query = "FOO".into();
        c.search();
        assert_eq!(c.find.hits, vec![(3, 8, 11), (3, 20, 23)]);
        c.step(1);
        assert_eq!(c.find.current, 1);
        c.step(1);
        assert_eq!(c.find.current, 0);
        let b = dir.join("b.bin");
        std::fs::write(&b, [0u8, 1, 2, 3]).unwrap();
        assert!(Code::load(&b).unwrap().binary);
        let big = dir.join("big.log");
        let line = "x".repeat(99) + "\n";
        std::fs::write(&big, line.repeat(MAX_BYTES / 100 + 50)).unwrap();
        let c = Code::load(&big).unwrap();
        assert!(c.truncated.is_some());
        assert!(c.text.len() <= MAX_BYTES + 1 && c.line(c.lines() - 1).len() == 99);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marking_splits_segments() {
        let w = Color32::WHITE;
        let t = Color32::TRANSPARENT;
        let mut segs = vec![(0, 5, w, t), (5, 10, w, t)];
        mark(&mut segs, 3, 7, Color32::RED);
        assert_eq!(segs, vec![(0, 3, w, t), (3, 5, w, Color32::RED), (5, 7, w, Color32::RED), (7, 10, w, t)]);
    }
}
