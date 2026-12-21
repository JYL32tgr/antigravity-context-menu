//! Safe, zero-shell-injection OS actions for revealing files, launching default/specific
//! applications, opening a terminal at a target directory, opening external URLs, and
//! native clipboard read/write fallbacks.
//!
//! Always scrubs `ELECTRON_RUN_AS_NODE`, `NODE_OPTIONS`, and internal host environment
//! variables so external Electron GUI apps (VS Code, Cursor, Obsidian, etc.) never inherit
//! internal tokens or silently exit as headless Node.js processes.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct EditorInfo {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing)]
    pub exe: String,
    #[serde(rename = "supportsLine")]
    pub supports_line: String,
}

#[derive(Clone, Debug)]
pub struct TerminalInfo {
    #[cfg(windows)]
    pub id: String,
    pub label: String,
    #[cfg(not(target_os = "macos"))]
    pub exe: String,
}

#[derive(Clone, Debug)]
pub struct InstalledApps {
    pub editors: Vec<EditorInfo>,
    pub terminal: Option<TerminalInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetFileSpec {
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub exists: bool,
    pub is_dir: bool,
}

const SCRUBBED_EXACT: &[&str] = &[
    "ELECTRON_RUN_AS_NODE",
    "ELECTRON_NO_ATTACH_CONSOLE",
    "ELECTRON_FORCE_IS_PACKAGED",
    "NODE_OPTIONS",
    "NODE_REPL_EXTERNAL_MODULE",
];

const SCRUBBED_PREFIXES: &[&str] = &[
    "ANTIGRAVITY_",
    "CODEIUM_",
    "JETSKI_",
    "VSCODE_IPC_",
    "VSCODE_NLS_",
    "VSCODE_PID",
    "VSCODE_CWD",
    "VSCODE_HANDLES_UNCAUGHT_ERRORS",
];

fn should_scrub_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    SCRUBBED_EXACT.contains(&upper.as_str())
        || SCRUBBED_PREFIXES.iter().any(|p| upper.starts_with(p))
}

pub fn build_clean_gui_env_from<I>(iter: I) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    iter.into_iter()
        .filter(|(k, _)| {
            let ks = k.to_string_lossy();
            !should_scrub_env_key(&ks)
        })
        .collect()
}

pub fn build_clean_gui_env() -> Vec<(OsString, OsString)> {
    build_clean_gui_env_from(std::env::vars_os())
}

/// Scrubs inherited sensitive/Electron host env vars from the current process while
/// single-threaded at startup, ensuring in-process Win32 `ShellExecuteW` children stay clean.
pub fn scrub_current_process_env() {
    let keys_to_remove: Vec<OsString> = std::env::vars_os()
        .map(|(k, _)| k)
        .filter(|k| should_scrub_env_key(&k.to_string_lossy()))
        .collect();
    for key in keys_to_remove {
        std::env::remove_var(key);
    }
}

/// Encodes UTF-8 text as a null-terminated UTF-16 buffer for Win32 APIs.
#[cfg(any(windows, test))]
fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decodes a bounded UTF-16 slice up to the first null terminator.
#[cfg(any(windows, test))]
fn decode_utf16_nul_bounded(units: &[u16]) -> String {
    let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len])
}

#[cfg(windows)]
fn shell_execute_open(target: &str, working_dir: Option<&str>) -> bool {
    const SW_SHOWNORMAL: i32 = 1;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let op_w = encode_utf16_nul("open");
    let file_w = encode_utf16_nul(target);
    let dir_w = working_dir.map(encode_utf16_nul);
    let dir_ptr = dir_w.as_ref().map_or(std::ptr::null(), Vec::as_ptr);

    let rc = unsafe { ShellExecuteW(0, op_w.as_ptr(), file_w.as_ptr(), std::ptr::null(), dir_ptr, SW_SHOWNORMAL) };
    rc > 32
}

#[cfg(windows)]
fn win32_open_clipboard_retry() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd_new_owner: isize) -> i32;
    }
    for attempt in 0..5 {
        if unsafe { OpenClipboard(0) } != 0 {
            return true;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    false
}

#[cfg(windows)]
fn win32_write_clipboard(text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    #[link(name = "user32")]
    extern "system" {
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(u_format: u32, h_mem: isize) -> isize;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> isize;
        fn GlobalFree(h_mem: isize) -> isize;
        fn GlobalLock(h_mem: isize) -> *mut u16;
        fn GlobalUnlock(h_mem: isize) -> i32;
    }

    if !win32_open_clipboard_retry() {
        return false;
    }

    let units = encode_utf16_nul(text);
    let byte_len = units.len() * std::mem::size_of::<u16>();
    let mut ok = false;
    unsafe {
        if EmptyClipboard() != 0 {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem != 0 {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
                    GlobalUnlock(hmem);
                    if SetClipboardData(CF_UNICODETEXT, hmem) != 0 {
                        // Ownership transferred to Windows on success; do not GlobalFree.
                        ok = true;
                    } else {
                        GlobalFree(hmem);
                    }
                } else {
                    GlobalFree(hmem);
                }
            }
        }
        CloseClipboard();
    }
    ok
}

#[cfg(windows)]
fn win32_read_clipboard() -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    #[link(name = "user32")]
    extern "system" {
        fn CloseClipboard() -> i32;
        fn GetClipboardData(u_format: u32) -> isize;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalLock(h_mem: isize) -> *mut u16;
        fn GlobalUnlock(h_mem: isize) -> i32;
        fn GlobalSize(h_mem: isize) -> usize;
    }

    if !win32_open_clipboard_retry() {
        return None;
    }

    let mut out = None;
    unsafe {
        let hdata = GetClipboardData(CF_UNICODETEXT);
        if hdata != 0 {
            let size_bytes = GlobalSize(hdata);
            let max_units = size_bytes / std::mem::size_of::<u16>();
            let ptr = GlobalLock(hdata) as *const u16;
            if !ptr.is_null() && max_units > 0 {
                let slice = std::slice::from_raw_parts(ptr, max_units);
                out = Some(decode_utf16_nul_bounded(slice));
                GlobalUnlock(hdata);
            }
        }
        CloseClipboard();
    }
    out
}

/// Parses optional user-supplied custom tools from `~/.gemini/config/context-menu-apps.json`.
/// Schema: `{ "editors": [ { "id": "jadx", "label": "JADX GUI", "exe": "...", "supportsLine": "none|goto|npp|colon" } ] }`
fn parse_custom_editors_json(raw: &str) -> Vec<EditorInfo> {
    const MAX_CUSTOM_EDITORS: usize = 16;
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(arr) = val.get("editors").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for item in arr.iter().take(MAX_CUSTOM_EDITORS) {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let label = item
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let exe = item
            .get("exe")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if id.is_empty() || label.is_empty() || exe.is_empty() {
            continue;
        }
        let raw_line_mode = item
            .get("supportsLine")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .trim()
            .to_ascii_lowercase();
        let supports_line = match raw_line_mode.as_str() {
            "goto" | "npp" | "colon" => raw_line_mode,
            _ => "none".to_string(),
        };
        out.push(EditorInfo {
            id: id.to_string(),
            label: label.to_string(),
            exe: exe.to_string(),
            supports_line,
        });
    }
    out
}

fn load_custom_editors(gemini_base: &Path) -> Vec<EditorInfo> {
    let cfg_path = gemini_base.join("config").join("context-menu-apps.json");
    let Ok(raw) = std::fs::read_to_string(cfg_path) else {
        return Vec::new();
    };
    parse_custom_editors_json(&raw)
        .into_iter()
        .filter(|e| Path::new(&e.exe).exists())
        .collect()
}

fn apply_clean_env(cmd: &mut Command, extra: &[(&str, &str)]) {
    cmd.env_clear();
    for (k, v) in build_clean_gui_env() {
        cmd.env(k, v);
    }
    for (k, v) in extra {
        cmd.env(k, v);
    }
}

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("USERPROFILE") {
            if !p.is_empty() {
                return PathBuf::from(p);
            }
        }
        let drive = std::env::var("HOMEDRIVE").unwrap_or_default();
        let path = std::env::var("HOMEPATH").unwrap_or_default();
        if !drive.is_empty() && !path.is_empty() {
            return PathBuf::from(format!("{drive}{path}"));
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(p) = std::env::var_os("HOME") {
            if !p.is_empty() {
                return PathBuf::from(p);
            }
        }
    }
    PathBuf::from(".")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + b - b'a'),
        b'A'..=b'F' => Some(10 + b - b'A'),
        _ => None,
    }
}

/// Parses optional trailing `#L<line>[C<col>][-L<end>]` anchor.
fn strip_hash_line_anchor(s: &str) -> (&str, u32, u32) {
    if let Some(pos) = s.rfind("#L") {
        let tail = &s[pos + 2..];
        let mut chars = tail.chars().peekable();
        let mut line_digits = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() {
                line_digits.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if !line_digits.is_empty() {
            let mut col = 0u32;
            if chars.peek() == Some(&'C') || chars.peek() == Some(&'c') {
                chars.next();
                let mut col_digits = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_digit() {
                        col_digits.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }
                col = col_digits.parse().unwrap_or(0);
            }
            let rest: String = chars.collect();
            let valid_range = rest.is_empty()
                || (rest.starts_with('-')
                    && rest[1..]
                        .trim_start_matches(['L', 'l'])
                        .chars()
                        .all(|c| c.is_ascii_digit())
                    && rest.len() > 1);
            if valid_range {
                let line = line_digits.parse().unwrap_or(0);
                return (&s[..pos], line, col);
            }
        }
    }
    (s, 0, 0)
}

/// Parses optional trailing `:line[:col]` while preserving Windows drive letters like `C:\`.
fn strip_colon_line_suffix(s: &str, is_win: bool) -> (&str, u32, u32) {
    let min_prefix = if is_win { 3 } else { 1 };
    if let Some(idx1) = s.rfind(':') {
        let part1 = &s[idx1 + 1..];
        if !part1.is_empty() && part1.chars().all(|c| c.is_ascii_digit()) && idx1 > min_prefix {
            let before1 = &s[..idx1];
            if let Some(idx2) = before1.rfind(':') {
                let part2 = &before1[idx2 + 1..];
                if !part2.is_empty()
                    && part2.chars().all(|c| c.is_ascii_digit())
                    && idx2 > min_prefix
                {
                    let line = part2.parse().unwrap_or(0);
                    let col = part1.parse().unwrap_or(0);
                    return (&before1[..idx2], line, col);
                }
            }
            let line = part1.parse().unwrap_or(0);
            return (before1, line, 0);
        }
    }
    (s, 0, 0)
}

fn expand_win_env_vars(s: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch == '%' {
            let mut name = String::new();
            let mut closed = false;
            for (_, inner) in chars.by_ref() {
                if inner == '%' {
                    closed = true;
                    break;
                }
                name.push(inner);
            }
            if closed && !name.is_empty() {
                if let Some(val) = vars.get(&name.to_ascii_uppercase()) {
                    out.push_str(val);
                    continue;
                }
                out.push('%');
                out.push_str(&name);
                out.push('%');
            } else {
                out.push('%');
                out.push_str(&name);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn normalize_path_separators_win(raw: &str) -> String {
    let replaced = raw.replace('/', "\\");
    // Preserve leading UNC `\\`
    let is_unc = replaced.starts_with("\\\\");
    let mut parts = Vec::new();
    for seg in replaced.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." && parts.len() > 1 {
            parts.pop();
            continue;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return replaced;
    }
    if is_unc {
        format!("\\\\{}", parts.join("\\"))
    } else if parts.len() == 1 && parts[0].ends_with(':') {
        format!("{}\\", parts[0])
    } else {
        parts.join("\\")
    }
}

fn is_win_absolute(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || s.starts_with("\\\\")
}

/// Normalizes a file reference string into a native OS path plus optional 1-based line/col.
pub fn normalize_target_file_spec_for_platform(
    raw_input: &str,
    raw_line: u32,
    is_win: bool,
    home: &Path,
    env_map: &HashMap<String, String>,
) -> Option<TargetFileSpec> {
    let mut text = raw_input.trim();
    if text.is_empty() {
        return None;
    }

    // Strip matching outer quotes or backticks
    if (text.starts_with('"') && text.ends_with('"') && text.len() >= 2)
        || (text.starts_with('\'') && text.ends_with('\'') && text.len() >= 2)
        || (text.starts_with('`') && text.ends_with('`') && text.len() >= 2)
    {
        text = text[1..text.len() - 1].trim();
    }

    let mut line = raw_line;
    let mut col = 0u32;

    let (without_hash, h_line, h_col) = strip_hash_line_anchor(text);
    text = without_hash;
    if line == 0 && h_line > 0 {
        line = h_line;
    }
    if h_col > 0 {
        col = h_col;
    }

    let lower = text.to_ascii_lowercase();
    let owned: String = if lower.starts_with("file://") {
        let after_scheme = if lower.starts_with("file://localhost/") {
            &text["file://localhost/".len()..]
        } else {
            &text["file://".len()..]
        };
        let without_q = after_scheme.split('?').next().unwrap_or(after_scheme);
        let (path_part, q_hash) = match without_q.find('#') {
            Some(i) => (&without_q[..i], &without_q[i..]),
            None => (without_q, ""),
        };
        if line == 0 && q_hash.len() > 1 {
            let digits: String = q_hash[1..]
                .trim_start_matches(['L', 'l'])
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(v) = digits.parse::<u32>() {
                line = v;
            }
        }
        let mut decoded = percent_decode(path_part);
        if is_win {
            let trimmed = decoded.trim_start_matches('/');
            if trimmed.len() >= 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' {
                decoded = trimmed.to_string();
            } else if path_part.starts_with('/') {
                decoded = format!("//{trimmed}");
            }
        } else if !decoded.starts_with('/') {
            decoded = format!("/{decoded}");
        }
        decoded
    } else if lower.starts_with("vscode://file/")
        || lower.starts_with("cursor://file/")
        || lower.starts_with("antigravity://file/")
    {
        let prefix_end = lower.find("://file/").map(|i| i + "://file/".len()).unwrap_or(0);
        let rest = percent_decode(text[prefix_end..].trim_start_matches('/'));
        let (no_line, l, c) = strip_colon_line_suffix(&rest, is_win);
        if line == 0 && l > 0 {
            line = l;
        }
        if col == 0 && c > 0 {
            col = c;
        }
        if is_win && no_line.len() >= 2 && no_line.as_bytes()[0].is_ascii_alphabetic() && no_line.as_bytes()[1] == b':' {
            no_line.to_string()
        } else {
            format!("/{}", no_line.trim_start_matches('/'))
        }
    } else {
        text.to_string()
    };

    let mut path_str = owned;

    // Expand leading `~`
    if path_str == "~" {
        path_str = home.to_string_lossy().into_owned();
    } else if let Some(rest) = path_str
        .strip_prefix("~/")
        .or_else(|| path_str.strip_prefix("~\\"))
    {
        let cleaned = rest.trim_start_matches(['/', '\\']);
        let base = home.to_string_lossy();
        if is_win {
            path_str = format!("{}\\{}", base.trim_end_matches(['/', '\\']), cleaned.replace('/', "\\"));
        } else {
            path_str = format!("{}/{}", base.trim_end_matches('/'), cleaned.replace('\\', "/"));
        }
    }

    // Expand Windows `%ENV_VAR%`
    if is_win && path_str.contains('%') {
        path_str = expand_win_env_vars(&path_str, env_map);
    }

    // Strip `:line[:col]` on non-URI paths
    let (stripped, s_line, s_col) = strip_colon_line_suffix(&path_str, is_win);
    if s_line > 0 {
        path_str = stripped.to_string();
        if line == 0 {
            line = s_line;
        }
        if col == 0 && s_col > 0 {
            col = s_col;
        }
    }

    if is_win {
        // Handle MSYS / Git-Bash `/c/Users/...` style paths when they exist
        let b = path_str.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
            let win_cand = format!(
                "{}:\\{}",
                (b[1] as char).to_ascii_uppercase(),
                path_str[3..].replace('/', "\\")
            );
            if Path::new(&win_cand).exists() {
                path_str = win_cand;
            }
        }
        if !is_win_absolute(&path_str) {
            return None;
        }
        path_str = normalize_path_separators_win(&path_str);
    } else {
        if !path_str.starts_with('/') {
            return None;
        }
        let mut segs: Vec<&str> = Vec::new();
        for seg in path_str.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                segs.pop();
            } else {
                segs.push(seg);
            }
        }
        path_str = format!("/{}", segs.join("/"));
    }

    let meta = std::fs::metadata(&path_str).ok();
    Some(TargetFileSpec {
        path: path_str,
        line,
        col,
        exists: meta.is_some(),
        is_dir: meta.is_some_and(|m| m.is_dir()),
    })
}

pub fn normalize_target_file_spec(raw_input: &str, raw_line: u32) -> Option<TargetFileSpec> {
    let env_map: HashMap<String, String> = std::env::vars()
        .map(|(k, v)| (k.to_ascii_uppercase(), v))
        .collect();
    normalize_target_file_spec_for_platform(
        raw_input,
        raw_line,
        cfg!(windows),
        &home_dir(),
        &env_map,
    )
}

fn find_nearest_existing_dir(path_str: &str) -> Option<PathBuf> {
    let mut cur = Path::new(path_str).parent()?;
    for _ in 0..24 {
        if cur.is_dir() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
    None
}

fn find_in_path(exe_name: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn scan_installed_apps() -> InstalledApps {
    let mut editors = Vec::new();
    #[allow(unused_assignments)]
    let mut terminal: Option<TerminalInfo> = None;

    #[cfg(windows)]
    {
        let local_app_data = std::env::var("LOCALAPPDATA")
            .unwrap_or_else(|_| home_dir().join("AppData").join("Local").to_string_lossy().into_owned());
        let prog_files = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
        let prog_files_x86 =
            std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());

        let extra_roots: Vec<String> = ['C', 'D', 'E', 'F']
            .into_iter()
            .flat_map(|d| [format!("{d}:\\Program Files"), format!("{d}:\\Program Files (x86)")])
            .collect();

        let add_editor = |editors: &mut Vec<EditorInfo>,
                          id: &str,
                          label: &str,
                          supports_line: &str,
                          exe_path_cmd: &str,
                          rel_candidates: &[String]| {
            if let Some(hit) = rel_candidates
                .iter()
                .find(|p| Path::new(p).is_file())
                .cloned()
                .or_else(|| find_in_path(exe_path_cmd))
            {
                editors.push(EditorInfo {
                    id: id.to_string(),
                    label: label.to_string(),
                    exe: hit,
                    supports_line: supports_line.to_string(),
                });
            }
        };

        let mut vscode_paths = vec![
            format!("{local_app_data}\\Programs\\Microsoft VS Code\\Code.exe"),
            format!("{prog_files}\\Microsoft VS Code\\Code.exe"),
        ];
        for r in &extra_roots {
            vscode_paths.push(format!("{r}\\Microsoft VS Code\\Code.exe"));
        }
        add_editor(&mut editors, "vscode", "VS Code", "goto", "Code.exe", &vscode_paths);

        let mut cursor_paths = vec![
            format!("{local_app_data}\\Programs\\cursor\\Cursor.exe"),
            format!("{prog_files}\\Cursor\\Cursor.exe"),
        ];
        for r in &extra_roots {
            cursor_paths.push(format!("{r}\\Cursor\\Cursor.exe"));
        }
        add_editor(&mut editors, "cursor", "Cursor", "goto", "Cursor.exe", &cursor_paths);

        let mut npp_paths = vec![
            format!("{prog_files}\\Notepad++\\notepad++.exe"),
            format!("{prog_files_x86}\\Notepad++\\notepad++.exe"),
        ];
        for r in &extra_roots {
            npp_paths.push(format!("{r}\\Notepad++\\notepad++.exe"));
        }
        add_editor(&mut editors, "notepadpp", "Notepad++", "npp", "notepad++.exe", &npp_paths);

        let mut subl_paths = vec![
            format!("{prog_files}\\Sublime Text\\subl.exe"),
            format!("{prog_files}\\Sublime Text 3\\subl.exe"),
        ];
        for r in &extra_roots {
            subl_paths.push(format!("{r}\\Sublime Text\\subl.exe"));
        }
        add_editor(&mut editors, "sublime", "Sublime Text", "colon", "subl.exe", &subl_paths);

        let notepad_paths = vec![
            format!("{sys_root}\\system32\\notepad.exe"),
            format!("{sys_root}\\notepad.exe"),
        ];
        add_editor(&mut editors, "notepad", "记事本 (Notepad)", "none", "notepad.exe", &notepad_paths);

        let wt_path = format!("{local_app_data}\\Microsoft\\WindowsApps\\wt.exe");
        let pwsh_path = format!("{prog_files}\\PowerShell\\7\\pwsh.exe");
        let ps_path = format!("{sys_root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");

        terminal = if Path::new(&wt_path).is_file() {
            Some(TerminalInfo {
                id: "wt".to_string(),
                label: "Windows Terminal".to_string(),
                exe: wt_path,
            })
        } else if Path::new(&pwsh_path).is_file() {
            Some(TerminalInfo {
                id: "pwsh".to_string(),
                label: "PowerShell 7".to_string(),
                exe: pwsh_path,
            })
        } else if Path::new(&ps_path).is_file() {
            Some(TerminalInfo {
                id: "powershell".to_string(),
                label: "Windows PowerShell".to_string(),
                exe: ps_path,
            })
        } else {
            Some(TerminalInfo {
                id: "cmd".to_string(),
                label: "命令提示符 (CMD)".to_string(),
                exe: "cmd.exe".to_string(),
            })
        };
    }

    #[cfg(target_os = "macos")]
    {
        let mac_editors = [
            ("vscode", "VS Code", "goto", "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code", "code"),
            ("cursor", "Cursor", "goto", "/Applications/Cursor.app/Contents/Resources/app/bin/cursor", "cursor"),
            ("sublime", "Sublime Text", "colon", "/Applications/Sublime Text.app/Contents/SharedSupport/bin/subl", "subl"),
            ("textedit", "TextEdit", "none", "/System/Applications/TextEdit.app", ""),
        ];
        for (id, label, line_mode, app_path, cli) in mac_editors {
            let hit = if Path::new(app_path).exists() {
                Some(app_path.to_string())
            } else if !cli.is_empty() {
                find_in_path(cli)
            } else {
                None
            };
            if let Some(exe) = hit {
                editors.push(EditorInfo {
                    id: id.to_string(),
                    label: label.to_string(),
                    exe,
                    supports_line: line_mode.to_string(),
                });
            }
        }
        terminal = if Path::new("/Applications/iTerm.app").exists() {
            Some(TerminalInfo {
                label: "iTerm".to_string(),
            })
        } else {
            Some(TerminalInfo {
                label: "Terminal".to_string(),
            })
        };
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let linux_editors = [
            ("vscode", "VS Code", "goto", "code"),
            ("cursor", "Cursor", "goto", "cursor"),
            ("sublime", "Sublime Text", "colon", "subl"),
            ("gedit", "Text Editor", "none", "gedit"),
            ("kate", "Kate", "none", "kate"),
        ];
        for (id, label, line_mode, bin) in linux_editors {
            if let Some(exe) = find_in_path(bin) {
                editors.push(EditorInfo {
                    id: id.to_string(),
                    label: label.to_string(),
                    exe,
                    supports_line: line_mode.to_string(),
                });
            }
        }
        let terms = [
            ("x-terminal-emulator", "Terminal"),
            ("gnome-terminal", "GNOME Terminal"),
            ("konsole", "Konsole"),
            ("kitty", "Kitty"),
            ("alacritty", "Alacritty"),
        ];
        for (bin, label) in terms {
            if let Some(exe) = find_in_path(bin) {
                terminal = Some(TerminalInfo {
                    label: label.to_string(),
                    exe,
                });
                break;
            }
        }
    }

    let gemini_base = crate::daemon::cached_gemini_base_dir();
    for custom in load_custom_editors(&gemini_base) {
        if !editors.iter().any(|e| e.id == custom.id) {
            editors.push(custom);
        }
    }

    InstalledApps { editors, terminal }
}

pub fn discover_installed_apps() -> InstalledApps {
    static CACHE: OnceLock<Mutex<Option<(Instant, InstalledApps)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cache.lock() {
        if let Some((ts, ref apps)) = *guard {
            if ts.elapsed() < Duration::from_secs(60) {
                return apps.clone();
            }
        }
        let fresh = scan_installed_apps();
        *guard = Some((Instant::now(), fresh.clone()));
        return fresh;
    }
    scan_installed_apps()
}

fn spawn_detached<S: AsRef<OsStr>>(
    exe: S,
    args: &[OsString],
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
) -> bool {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    apply_clean_env(&mut cmd, extra_env);
    cmd.spawn().is_ok()
}

/// 1. Reveal a file or directory in the OS file manager.
pub fn reveal_in_file_manager(raw_path: &str) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, 0) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };

    #[cfg(windows)]
    {
        if spec.exists {
            let arg = OsString::from(format!("/select,{}", spec.path));
            let ok = spawn_detached("explorer.exe", &[arg], None, &[]);
            return json!({ "ok": ok, "message": if ok { "已在资源管理器中定位" } else { "启动资源管理器失败" } });
        }
        if let Some(fallback) = find_nearest_existing_dir(&spec.path) {
            let ok = spawn_detached("explorer.exe", &[fallback.into_os_string()], None, &[]);
            return json!({ "ok": ok, "message": "目标不存在，已打开最近的上级目录" });
        }
        json!({ "ok": false, "message": "文件及上级目录均不存在" })
    }

    #[cfg(target_os = "macos")]
    {
        if spec.exists {
            let ok = spawn_detached(
                "open",
                &[OsString::from("-R"), OsString::from(&spec.path)],
                None,
                &[],
            );
            return json!({ "ok": ok, "message": if ok { "已在 Finder 中显示" } else { "打开 Finder 失败" } });
        }
        if let Some(fallback) = find_nearest_existing_dir(&spec.path) {
            let ok = spawn_detached("open", &[fallback.into_os_string()], None, &[]);
            return json!({ "ok": ok, "message": "目标不存在，已打开上级目录" });
        }
        json!({ "ok": false, "message": "路径不存在" })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if spec.exists {
            if spec.is_dir {
                Some(PathBuf::from(&spec.path))
            } else {
                Path::new(&spec.path).parent().map(Path::to_path_buf)
            }
        } else {
            find_nearest_existing_dir(&spec.path)
        };
        if let Some(d) = dir {
            let ok = spawn_detached("xdg-open", &[d.into_os_string()], None, &[]);
            return json!({ "ok": ok, "message": if ok { "已打开所在目录" } else { "打开目录失败" } });
        }
        json!({ "ok": false, "message": "路径不存在" })
    }
}

/// 2. Open file/folder using OS default application.
pub fn open_with_default_app(raw_path: &str) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, 0) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };
    if !spec.exists {
        return json!({ "ok": false, "message": "目标文件或文件夹不存在" });
    }

    #[cfg(windows)]
    {
        let ok = shell_execute_open(&spec.path, None);
        let msg = if spec.is_dir {
            if ok { "已打开文件夹" } else { "打开文件夹失败" }
        } else if ok {
            "已调用默认程序打开"
        } else {
            "启动失败"
        };
        json!({ "ok": ok, "message": msg })
    }

    #[cfg(target_os = "macos")]
    {
        let ok = spawn_detached("open", &[OsString::from(&spec.path)], None, &[]);
        json!({ "ok": ok, "message": "已调用默认程序打开" })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let ok = spawn_detached("xdg-open", &[OsString::from(&spec.path)], None, &[]);
        json!({ "ok": ok, "message": "已调用默认程序打开" })
    }
}

/// 3. Open file using a specific discovered editor (with line jump) or Windows "Open With" dialog.
pub fn open_with_specific_app(raw_path: &str, app_id: &str, raw_line: u32) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, raw_line) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };
    if !spec.exists {
        return json!({ "ok": false, "message": "目标路径不存在" });
    }

    #[cfg(windows)]
    if app_id == "open_as_dialog" {
        if spec.is_dir {
            let ok = shell_execute_open(&spec.path, None);
            return json!({ "ok": ok, "message": "已打开文件夹" });
        }
        let ok = spawn_detached(
            "rundll32.exe",
            &[
                OsString::from("shell32.dll,OpenAs_RunDLL"),
                OsString::from(&spec.path),
            ],
            None,
            &[],
        );
        return json!({ "ok": ok, "message": "已调起系统「打开方式」" });
    }

    let apps = discover_installed_apps();
    let Some(editor) = apps.editors.iter().find(|e| e.id == app_id) else {
        return open_with_default_app(&spec.path);
    };

    #[cfg(target_os = "macos")]
    if editor.exe.ends_with(".app") {
        let ok = spawn_detached(
            "open",
            &[
                OsString::from("-a"),
                OsString::from(&editor.exe),
                OsString::from(&spec.path),
            ],
            None,
            &[],
        );
        return json!({ "ok": ok, "message": format!("已使用 {} 打开", editor.label) });
    }

    let line = spec.line;
    let col = if spec.col > 0 { spec.col } else { 1 };
    let args: Vec<OsString> = if !spec.is_dir && line > 0 {
        match editor.supports_line.as_str() {
            "goto" => vec![
                OsString::from("--goto"),
                OsString::from(format!("{}:{line}:{col}", spec.path)),
            ],
            "npp" => vec![
                OsString::from(format!("-n{line}")),
                OsString::from(&spec.path),
            ],
            "colon" => vec![OsString::from(format!("{}:{line}:{col}", spec.path))],
            _ => vec![OsString::from(&spec.path)],
        }
    } else {
        vec![OsString::from(&spec.path)]
    };

    let cwd = if spec.is_dir {
        Some(PathBuf::from(&spec.path))
    } else {
        Path::new(&spec.path).parent().map(Path::to_path_buf)
    };
    let ok = spawn_detached(&editor.exe, &args, cwd.as_deref(), &[]);
    json!({
        "ok": ok,
        "message": if ok { format!("已使用 {} 打开", editor.label) } else { format!("启动 {} 失败", editor.label) }
    })
}

/// 4. Open terminal in the target file's parent directory (or directory itself).
pub fn open_terminal_at_path(raw_path: &str) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, 0) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };
    let target_dir = if spec.exists {
        if spec.is_dir {
            Some(PathBuf::from(&spec.path))
        } else {
            Path::new(&spec.path).parent().map(Path::to_path_buf)
        }
    } else {
        find_nearest_existing_dir(&spec.path)
    };
    let Some(dir) = target_dir else {
        return json!({ "ok": false, "message": "目录不存在" });
    };
    #[cfg(any(windows, target_os = "macos"))]
    let dir_str = dir.to_string_lossy().into_owned();

    #[cfg(windows)]
    {
        let apps = discover_installed_apps();
        let term = apps.terminal;
        let ok = if let Some(ref t) = term {
            if t.id == "wt" {
                spawn_detached(
                    &t.exe,
                    &[OsString::from("-d"), OsString::from(&dir_str)],
                    Some(&dir),
                    &[],
                )
            } else {
                shell_execute_open(&t.exe, Some(&dir_str))
            }
        } else {
            false
        };
        json!({ "ok": ok, "message": if ok { "已在所在目录打开终端" } else { "打开终端失败" } })
    }

    #[cfg(target_os = "macos")]
    {
        let app_name = discover_installed_apps()
            .terminal
            .map(|t| t.label)
            .unwrap_or_else(|| "Terminal".to_string());
        let ok = spawn_detached(
            "open",
            &[
                OsString::from("-a"),
                OsString::from(app_name),
                OsString::from(&dir_str),
            ],
            None,
            &[],
        );
        json!({ "ok": ok, "message": "已在所在目录打开终端" })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(term) = discover_installed_apps().terminal {
            let ok = spawn_detached(&term.exe, &[], Some(&dir), &[]);
            return json!({ "ok": ok, "message": "已在所在目录打开终端" });
        }
        json!({ "ok": false, "message": "未检测到可用终端" })
    }
}

pub fn is_valid_external_url(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !trimmed.contains(char::is_whitespace)
}

/// 5. Open external HTTP/HTTPS URL in the default browser.
pub fn open_external_url(raw_url: &str) -> Value {
    let trimmed = raw_url.trim();
    if !is_valid_external_url(trimmed) {
        return json!({ "ok": false, "message": "仅支持合法的 http/https 链接" });
    }

    #[cfg(windows)]
    {
        let ok = shell_execute_open(trimmed, None);
        json!({ "ok": ok })
    }

    #[cfg(target_os = "macos")]
    {
        let ok = spawn_detached("open", &[OsString::from(trimmed)], None, &[]);
        json!({ "ok": ok })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let ok = spawn_detached("xdg-open", &[OsString::from(trimmed)], None, &[]);
        json!({ "ok": ok })
    }
}

/// 6. Native OS clipboard write fallback.
pub fn write_clipboard_native(text: &str) -> Value {
    #[cfg(not(windows))]
    use std::io::Write;

    #[cfg(windows)]
    {
        let ok = win32_write_clipboard(text);
        json!({ "ok": ok })
    }

    #[cfg(target_os = "macos")]
    {
        let Ok(mut child) = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return json!({ "ok": false });
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let ok = child.wait().is_ok_and(|s| s.success());
        json!({ "ok": ok })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ];
        for (bin, args) in candidates {
            if let Ok(mut child) = Command::new(bin)
                .args(*args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                let ok = child.wait().is_ok_and(|s| s.success());
                return json!({ "ok": ok });
            }
        }
        json!({ "ok": false })
    }
}

/// 7. Native OS clipboard read fallback.
pub fn read_clipboard_native() -> Value {
    #[cfg(windows)]
    {
        match win32_read_clipboard() {
            Some(text) => json!({ "ok": true, "text": text }),
            None => json!({ "ok": false, "text": "" }),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let Ok(out) = Command::new("pbpaste").stdin(Stdio::null()).output() else {
            return json!({ "ok": false, "text": "" });
        };
        json!({
            "ok": out.status.success(),
            "text": String::from_utf8_lossy(&out.stdout)
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("wl-paste", &["--no-newline"]),
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
        ];
        for (bin, args) in candidates {
            if let Ok(out) = Command::new(bin).args(*args).stdin(Stdio::null()).output() {
                if out.status.success() {
                    return json!({ "ok": true, "text": String::from_utf8_lossy(&out.stdout) });
                }
            }
        }
        json!({ "ok": false, "text": "" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_electron_and_internal_env_vars() {
        let input = vec![
            (OsString::from("ELECTRON_RUN_AS_NODE"), OsString::from("1")),
            (OsString::from("NODE_OPTIONS"), OsString::from("--require foo")),
            (OsString::from("ANTIGRAVITY_CSRF_TOKEN"), OsString::from("secret")),
            (OsString::from("VSCODE_IPC_HOOK"), OsString::from("pipe")),
            (OsString::from("PATH"), OsString::from("/usr/bin")),
        ];
        let out = build_clean_gui_env_from(input);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, OsString::from("PATH"));
    }

    #[test]
    fn normalizes_windows_and_posix_file_specs() {
        let mut env_map = HashMap::new();
        env_map.insert("USERPROFILE".to_string(), "C:\\Users\\DemoUser".to_string());

        let win_home = Path::new("C:\\Users\\DemoUser");
        let w1 = normalize_target_file_spec_for_platform(
            "file:///C:/Users/DemoUser/project/main.rs#L12-L20",
            0,
            true,
            win_home,
            &env_map,
        )
        .expect("win file uri");
        assert_eq!(w1.path, "C:\\Users\\DemoUser\\project\\main.rs");
        assert_eq!(w1.line, 12);

        let w2 = normalize_target_file_spec_for_platform(
            "`%USERPROFILE%\\notes\\todo.md:42:7`",
            0,
            true,
            win_home,
            &env_map,
        )
        .expect("win env var path");
        assert_eq!(w2.path, "C:\\Users\\DemoUser\\notes\\todo.md");
        assert_eq!(w2.line, 42);
        assert_eq!(w2.col, 7);

        let posix_home = Path::new("/home/demouser");
        let p1 = normalize_target_file_spec_for_platform(
            "~/src/app%20dir/index.js#L9C4",
            0,
            false,
            posix_home,
            &HashMap::new(),
        )
        .expect("posix tilde");
        assert_eq!(p1.path, "/home/demouser/src/app%20dir/index.js");
        assert_eq!(p1.line, 9);
        assert_eq!(p1.col, 4);

        let p2 = normalize_target_file_spec_for_platform(
            "file:///home/demouser/my%20file.txt",
            0,
            false,
            posix_home,
            &HashMap::new(),
        )
        .expect("posix file uri");
        assert_eq!(p2.path, "/home/demouser/my file.txt");
    }

    #[test]
    fn validates_external_urls_strictly() {
        assert!(is_valid_external_url("https://github.com/"));
        assert!(is_valid_external_url("http://example.com/a?b=1"));
        assert!(!is_valid_external_url("javascript:alert(1)"));
        assert!(!is_valid_external_url("file:///etc/passwd"));
        assert!(!is_valid_external_url("https://example.com/bad url"));
    }

    #[test]
    fn encodes_and_decodes_utf16_nul_bounded() {
        let sample = "你好 Antigravity 🚀";
        let mut buf = encode_utf16_nul(sample);
        assert_eq!(buf.last().copied(), Some(0));
        // Append trailing garbage after NUL terminator to confirm bounded stop
        buf.extend_from_slice(&[b'X' as u16, b'Y' as u16]);
        assert_eq!(decode_utf16_nul_bounded(&buf), sample);
    }

    #[test]
    fn parses_custom_editors_config_safely() {
        let raw = r#"{
            "editors": [
                { "id": "jadx", "label": "JADX GUI", "exe": "C:\\Tools\\jadx-gui.exe", "supportsLine": "none" },
                { "id": "ed", "label": "Custom Code", "exe": "/usr/bin/code", "supportsLine": "goto" },
                { "id": "", "label": "Missing ID", "exe": "/bin/true" },
                { "id": "badmode", "label": "Fallback Mode", "exe": "/bin/echo", "supportsLine": "weird" }
            ]
        }"#;
        let parsed = parse_custom_editors_json(raw);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].id, "jadx");
        assert_eq!(parsed[1].supports_line, "goto");
        assert_eq!(parsed[2].supports_line, "none");
        assert!(parse_custom_editors_json("not json").is_empty());
    }
}
