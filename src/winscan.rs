//! `release winscan`: finds C++ and Rust code that is likely to break on Windows, without
//! Windows: paths spelled out in tests, native paths, line ends. It knows patterns, not the
//! language: what it finds may be right, and then says so (`OK`) or is in the baseline.

use anyhow::{Context, Result};
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::LazyLock;

/// The findings that were there when the scan came to a repository: `<file>\t<line's text>`.
const BASELINE: &str = ".winscan-baseline";
const ENDINGS: &[&str] = &["*.rs", "*.cpp", "*.hpp", "*.h", "*.cc"];

macro_rules! re {
    ($name:ident, $($part:literal)+) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!($($part),+)).unwrap());
    };
}
// On the line itself or the one before.
re!(OK, r"windows: ok, \S");
re!(FOREIGN, r"(^|/)(vendor|external|third_party|port11)/");
re!(TEST_FILE, r"(^|/)tests?/|_tests?\.\w+$|(^|/)test_");
re!(TEST_MODULE, r"#\[cfg\(test\)\]\s*mod");
re!(COMPARE, r"\b(assert|assert_eq|assert_ne|QCOMPARE|QVERIFY2?|CHECK\w*|REQUIRE\w*|EXPECT_\w+|ASSERT_\w+)!?\s*\(");
re!(STRING, r#""((?:[^"\\\n]|\\.)*)""#);
// A file's name after a folder; a text that starts with a separator.
re!(PATH, r"(?:^|[\s:'(])(?:\.{0,2}|[\w{}.-]+)/[\w{}./-]*\.\w{2,}|^/[\w.{}-]+(?:/|:|\.\w+|$)|^\{\w*\}/\w|^/$|\bhost:/\w");
re!(NO_PATH, r"://|^/dev/|\\n|\bapplication/|\btext/");
// Not text that is compared: a file that is opened, the arguments of a command.
re!(ACCESS, r#"\.join\(\s*"[^"]*"\s*\)|\bread\w*\(\s*\w+\("[^"]*"\)|&\[[^\]]*\]"#);
// What a program shows or returns as text.
re!(SHOWN, r"\bcommand\(|\bsaid\(\)|\b(out|got|err|stdout|stderr|port|text|output|message)\b"
    r"|\.contains\(|\.ends_?[wW]ith\(|\.starts_?[wW]ith\(|format!");
re!(SAFE, r"\bnative\(|shellPath\(|shownPath\(|toNativeSeparators\(|MAIN_SEPARATOR|Path::new\(|PathBuf::from\(|generic_string\(");
re!(JOINED, r#"(?:filePath|\bin|\bout|\bat)\("[^"]*"\)\s*\+|\+\s*(?:dir->filePath|dir\.filePath|in|out|at)\("[^"]*"\)"#);
re!(LOSSY, r"\.to_string_lossy\(\)|\.display\(\)|\.string\(\)");
re!(STREAM, r"\b[io]?fstream\s+\w+\s*[({][^;]+[)}]\s*;|\b[io]fstream\s*\([^;)]+\)");
// What it is called on, and what follows.
re!(NATIVE, r"([*!]?)\s*((?:\w|::|\.|->|\(\)|\[\w*\])+|\))\.string\(\)(\s*(?:\?|&&|\|\|))?");
re!(IN_IF, r"(?:\bif \(|&& |\|\| )$");
// Text as a path. A literal, a macro's folder and text of another type are no matter.
re!(FROM_TEXT, r"\b(?:filesystem|fs)::path(?:\s+\w+)?\(([a-z_*][\w.:>*\[\]-]*)\)");
re!(OTHER_TEXT, r"u8|[wW]String|[wW]str");
re!(OPENED, r"\b[io]?fstream(?:\s+\w+)?\s*[({]\s*(\w+)\s*[,)}]|\bfopen\(\s*(\w+)\.c_str\(\)");
re!(WINDOWS_IF, r"^\s*#\s*if.*(Q_OS_WIN|_WIN32)");

/// Line (from 1) and what is wrong there.
type Findings = BTreeMap<usize, String>;

/// `text` without what stands between a preprocessor condition on Windows and its end: whoever
/// wrote it thought of Windows. The lines stay.
fn without_conditions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0;
    for line in text.split_inclusive('\n') {
        let directive = line.trim_start().strip_prefix('#').map(str::trim_start);
        if depth > 0 {
            match directive {
                Some(d) if d.starts_with("if") => depth += 1,
                Some(d) if d.starts_with("endif") => depth -= 1,
                _ => {}
            }
        } else if WINDOWS_IF.is_match(line) {
            depth = 1;
        } else {
            out.push_str(line);
            continue;
        }
        out.push('\n');
    }
    out
}

/// Where test code starts: a test file is all of it, a Rust file its test module.
fn tests_from(path: &str, text: &str) -> usize {
    if TEST_FILE.is_match(path) {
        0
    } else if path.ends_with(".rs") {
        TEST_MODULE.find(text).map_or(text.len(), |m| m.start())
    } else {
        text.len()
    }
}

/// `text` up to the parenthesis that closes its first one.
fn parentheses(text: &str) -> &str {
    let bytes = text.as_bytes();
    let (mut depth, mut quoted, mut i) = (0, false, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' if !(bytes.get(i.wrapping_sub(1)) == Some(&b'\'') && bytes.get(i + 1) == Some(&b'\'')) => quoted = !quoted,
            b'(' | b'[' | b'{' if !quoted => depth += 1,
            b')' | b']' | b'}' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return &text[..=i];
                }
            }
            _ => {}
        }
        i += 1;
    }
    text.lines().next().unwrap_or("")
}

/// Whether the last declaration of `name` in `before` makes it a string.
fn is_text(before: &str, name: &str) -> bool {
    let declared = Regex::new(&format!(r"\b(string|string_view|path)\s*&?\s+&?{name}\b")).unwrap();
    declared.captures_iter(before).last().is_some_and(|c| &c[1] != "path")
}

fn scan(path: &str, text: &str) -> Findings {
    let text = &without_conditions(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Findings::new();
    let mut add = |at: usize, length: usize, why: String| {
        let first = text[..at].matches('\n').count();
        let last = first + text[at..at + length].matches('\n').count();
        if lines[first].trim_start().starts_with("//") {
            return;
        }
        if !lines[first.saturating_sub(1)..=last.min(lines.len() - 1)].iter().any(|l| OK.is_match(l)) {
            found.entry(first + 1).or_insert(why);
        }
    };
    let from = tests_from(path, text);
    for m in COMPARE.find_iter(&text[from..]) {
        let start = from + m.start();
        let whole = parentheses(&text[from + m.end() - 1..]);
        if SAFE.is_match(whole) {
            continue;
        }
        let s = ACCESS.replace_all(whole, " ");
        let mut strings = STRING.captures_iter(&s).map(|c| c.get(1).unwrap().as_str());
        let length = m.len() - 1 + whole.len();
        if JOINED.is_match(&s) {
            add(start, length, "a path is joined as text and compared".into());
        } else if let Some(p) = strings.find(|t| PATH.is_match(t) && !NO_PATH.is_match(t))
            && (SHOWN.is_match(&s) || LOSSY.is_match(&s))
        {
            add(start, length, format!("a path is spelled out: \"{p}\""));
        }
    }
    if !path.ends_with(".rs") {
        for m in STREAM.find_iter(text).filter(|m| !m.as_str().contains("binary")) {
            add(m.start(), m.len(), "a file is opened as text, with CR LF on Windows: std::ios::binary".into());
        }
        if text.contains("std::filesystem") || text.contains("fs::") {
            for c in NATIVE.captures_iter(text) {
                let m = c.get(0).unwrap();
                // An optional's or a pointer's: no path.
                let tested = c.get(3).is_some() || (IN_IF.is_match(&text[..m.start()]) && text[m.end()..].starts_with(')'));
                if c[1].is_empty() && !tested {
                    let at = m.end() - ".string()".len();
                    add(at, 1, "a path's string() is in Windows' code page, with \\, and can throw: UTF-8 by generic_u8string()".into());
                }
            }
        }
        // Tests use names of their own.
        if from > 0 {
            for c in FROM_TEXT.captures_iter(text).filter(|c| !OTHER_TEXT.is_match(&c[1])) {
                let m = c.get(0).unwrap();
                add(m.start(), m.len(), "text becomes a path: Windows reads it in its code page, not as UTF-8".into());
            }
            for c in OPENED.captures_iter(text) {
                let name = c.get(1).or(c.get(2)).unwrap().as_str();
                if is_text(&text[..c.get(0).unwrap().start()], name) {
                    let m = c.get(0).unwrap();
                    add(m.start(), m.len(), "a file is opened by a name as text: Windows reads it in its code page, not as UTF-8".into());
                }
            }
        }
    }
    found
}

/// Whether there is nothing new. `write_baseline`: accept what there is now.
pub fn run(dir: &Path, write_baseline: bool) -> Result<bool> {
    let root = crate::git::toplevel(dir)?;
    let root = Path::new(&root);
    let mut args = vec!["ls-files", "--"];
    args.extend(ENDINGS);
    let names = crate::git::capture_in(root, &args)?;

    let baseline = root.join(BASELINE);
    let old = if baseline.exists() { std::fs::read_to_string(&baseline)? } else { String::new() };
    let mut known: HashMap<&str, usize> = HashMap::new();
    for entry in old.lines().filter(|l| !l.starts_with('#')) {
        *known.entry(entry).or_default() += 1;
    }

    let (mut all, mut new) = (Vec::new(), Vec::new());
    for name in names.lines().filter(|n| !FOREIGN.is_match(n)) {
        // Deleted, but not yet in git.
        let Ok(bytes) = std::fs::read(root.join(name)) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        for (line, why) in scan(name, &text) {
            let entry = format!("{name}\t{}", lines[line - 1].trim());
            match known.get_mut(entry.as_str()) {
                Some(n) if *n > 0 => *n -= 1,
                _ => new.push(format!("{name}:{line}: {why}")),
            }
            all.push(entry);
        }
    }
    let attributes = std::fs::read_to_string(root.join(".gitattributes")).unwrap_or_default();
    let line_ends = attributes.lines().any(|l| l.starts_with("* ") && l.contains("eol=lf"));
    if !line_ends {
        new.push(".gitattributes: `* text=auto eol=lf` is missing: on Windows a checkout gets CR LF".into());
    }

    if write_baseline {
        anyhow::ensure!(line_ends, "{}", new.last().unwrap());
        let head = "# What `release winscan` found when it came here: not checked, not reported. Shorten it, never extend it.\n";
        let body: String = all.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&baseline, format!("{head}{body}")).with_context(|| format!("write {}", baseline.display()))?;
        println!("{} finding(s) in {BASELINE}", all.len());
        return Ok(true);
    }
    for n in &new {
        println!("{n}");
    }
    let known = all.len() + usize::from(!line_ends) - new.len();
    println!("Windows scan: {} new, {known} in the baseline", new.len());
    if !new.is_empty() {
        println!("Correct them, or say why a line is right, on it or above it: `// windows: ok, <why>`");
    }
    Ok(new.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(path: &str, text: &str) -> Vec<usize> {
        scan(path, text).into_keys().collect()
    }

    /// Each broke a release of Sharp-Data-Exchange on Windows.
    #[test]
    fn mistakes_that_happened() {
        for (path, line) in [
            ("tests/a.rs", r#"assert!(got.contains("out/ATLANTIS.PUN") && got.contains("(text"), "{got}");"#),
            ("tests/a.rs", r#"assert!(out.contains("CAL.BAS -> out/CAL.bas"), "{out}");"#),
            ("tests/a.rs", "assert!(\n    port.ends_with(\"/Calc-U-1600/calcu1600-rs232c.serial\"),\n    \"{port}\"\n);"),
            ("tests/a.rs", r#"assert_eq!(c.emulator_dir(), format!("{}/x", home.trim_end_matches('/')));"#),
            ("t/a_test.cpp", r#"QVERIFY(command().startsWith("sde convert ") && command().endsWith("/out/"));"#),
            ("t/a_test.cpp", r#"QVERIFY2(command().endsWith("/out/P.floppy.yaml:1:"), qPrintable(command()));"#),
            ("t/a_test.cpp", r#"QCOMPARE(command({a}, Place::in("/o x", true)), QString("sde convert /p/a.dat 'host:/o x:'"));"#),
            ("t/a_test.cpp", r#"QCOMPARE(command(), "sde put -d pc1600 " + at("hello.bas"));"#),
            ("t/a_test.cpp", r#"QCOMPARE(command(), "sde drive host:" + dir->filePath("in") + ':');"#),
            ("t/a_test.cpp", r#"QCOMPARE(command(), "sde drive " + in("Disk.floppy.yaml") + ":0:");"#),
        ] {
            assert_eq!(found(path, line), [1], "{line}");
        }
    }

    #[test]
    fn what_is_right_is_not_reported() {
        for (path, line) in [
            ("tests/a.rs", r#"assert_eq!(std::fs::read_to_string(dir.join("out/CAL.bas")).unwrap(), want);"#),
            ("tests/a.rs", r#"assert!(fails(&dir, &["convert", "in/x.dat", "y.dat"]).contains("--start-address"));"#),
            ("tests/a.rs", r#"assert_eq!(&out[0..4], &want[0..4], "header magic/type/COM");"#),
            ("tests/a.rs", r#"assert!(dbg.contains("\"path\": \"<cuasm>/PC1600.inc\""), "{dbg}");"#),
            ("tests/a.rs", r#"assert!(Path::new(&port).ends_with("Calc-U-1600/x.serial"));"#),
            ("t/a_test.cpp", r#"QVERIFY(read(at("got/mine.bas")).contains("LLINE"));"#),
            ("t/a_test.cpp", r#"QCOMPARE(command(), "sde put " + selection::shellPath(at("globe.bas")));"#),
            ("t/a_test.cpp", "#ifndef Q_OS_WIN\nQVERIFY(command().endsWith(\"/out/\"));\n#endif\n"),
            ("t/a_test.cpp", "// windows: ok, Qt's own form\nQVERIFY(folder.endsWith(\"/out\"));"),
            // No test
            ("src/a.rs", r#"assert!(got.contains("out/A.PUN"));"#),
        ] {
            assert!(found(path, line).is_empty(), "{line}: {:?}", scan(path, line));
        }
    }

    #[test]
    fn files_and_native_paths_in_cpp() {
        let text = "namespace fs = std::filesystem;\nstd::ofstream f(p);\nstd::ofstream g(p, std::ios::binary);\n\
                    std::ofstream later;\nauto a = p.string();\nauto b = p.generic_string();\n\
                    std::ifstream in(p); // windows: ok, read by line\n";
        assert_eq!(found("src/a.cpp", text), [2, 5]);
        // Text that becomes a path, in a program and not in a test.
        let text = "void f(const std::string& name, const fs::path& p) {\n  std::ifstream a(name, std::ios::binary);\n\
                    \x20 std::ifstream b(p, std::ios::binary);\n  FILE* c = std::fopen(name.c_str(), \"rb\");\n\
                    \x20 fs::path d(name);\n  auto e = fs::path(\"roms\") / fs::path(std::u8string(x));\n}\n\
                    fs::path home(const std::string& s);\n// fs::path(name) reads it\n";
        assert_eq!(found("src/a.cpp", text), [2, 4, 5]);
        assert!(found("tests/a.cpp", text).is_empty());
        // An optional string of that name.
        let text = "using fs::path;\nif (!v.string()) return;\nf(*v.string());\nif (e.string()) g(*e.string());\n\
                    auto s = v.string() ? *v.string() : t;\nauto n = p.filename().string();\nauto m = (a / b).string();\n";
        assert_eq!(found("src/a.cpp", text), [6, 7]);
        // Without file system paths, string() is something else.
        assert!(found("src/b.cpp", "auto a = value.string();").is_empty());
    }

    #[test]
    fn the_lines_after_a_condition_keep_their_numbers() {
        let text = "#ifdef _WIN32\n#if X\n#endif\nstd::ofstream f(p);\n#else\n#endif\nstd::ofstream g(p);\n";
        assert_eq!(found("a.cpp", text), [7]);
    }

    #[test]
    fn a_baseline_hides_only_what_it_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let git = |args: &[&str]| assert!(crate::sh::output_in(dir, "git", args).unwrap().0);
        git(&["init", "-q"]);
        std::fs::write(dir.join("a.cpp"), "std::ofstream f(p);\n").unwrap();
        git(&["add", "."]);
        assert!(!run(dir, false).unwrap());
        assert!(run(dir, true).is_err(), "line ends have no baseline");
        std::fs::write(dir.join(".gitattributes"), "* text=auto eol=lf\n").unwrap();
        assert!(run(dir, true).unwrap() && run(dir, false).unwrap());
        // Moved: still known. A second one like it: new.
        std::fs::write(dir.join("a.cpp"), "\n\nstd::ofstream f(p);\n").unwrap();
        assert!(run(dir, false).unwrap());
        std::fs::write(dir.join("a.cpp"), "std::ofstream f(p);\nstd::ofstream f(p);\n").unwrap();
        assert!(!run(dir, false).unwrap());
    }
}
