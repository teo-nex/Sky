pub const SKELETON_THRESHOLD_BYTES: usize = 1500;
pub const PREFILL_WRITE_MAX_BYTES: usize = 8192;
pub const PREFILL_SMALL_TASK_MAX_BYTES: usize = 16_384;
pub const DISTILL_MAX_BYTES: usize = 1200;

pub fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    (text.len() as u64).div_ceil(4)
}

/// Strips ANSI CSI escape sequences (`ESC [ ... <letter>`) from terminal output.
pub fn strip_ansi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            i += 2;
            while i < bytes.len() {
                let c = bytes[i];
                i += 1;
                if (0x40..=0x7e).contains(&c) {
                    break;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn is_signature_line(trimmed: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "import ",
        "from ",
        "use ",
        "package ",
        "namespace ",
        "#include ",
        "export ",
        "def ",
        "async def ",
        "class ",
        "fn ",
        "pub fn ",
        "pub(crate) fn ",
        "async fn ",
        "pub async fn ",
        "struct ",
        "pub struct ",
        "enum ",
        "pub enum ",
        "trait ",
        "pub trait ",
        "impl ",
        "type ",
        "pub type ",
        "interface ",
        "function ",
        "async function ",
        "func ",
        "const ",
        "pub const ",
    ];
    PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

/// Compresses large source files into a line-indexed structural skeleton.
/// Files at or below `SKELETON_THRESHOLD_BYTES` (or TASK.md) are returned intact with line numbers.
pub fn compress_to_skeleton(rel: &str, text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let is_task_doc = rel.eq_ignore_ascii_case("TASK.md") || rel.ends_with("/TASK.md");
    if text.len() <= SKELETON_THRESHOLD_BYTES
        || (is_task_doc && text.len() <= PREFILL_SMALL_TASK_MAX_BYTES)
    {
        let mut out = String::with_capacity(text.len() + total * 6);
        for (i, line) in lines.iter().enumerate() {
            out.push_str(&format!("{}| {}\n", i + 1, line));
        }
        return out;
    }

    let mut out = String::with_capacity(1024);
    out.push_str(&format!(
        "[skeleton of {rel} ({total} lines, {} bytes) — call code_read(path, start, end) for exact bodies]\n",
        text.len()
    ));

    let mut skipped = 0usize;
    let mut kept = 0usize;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let indent_ok = !line.starts_with("        ");
        if indent_ok && is_signature_line(trimmed) {
            if skipped > 0 {
                out.push_str(&format!("  ... ({skipped} lines omitted)\n"));
                skipped = 0;
            }
            out.push_str(&format!("{}| {}\n", i + 1, line));
            kept += 1;
        } else {
            skipped += 1;
        }
    }
    if skipped > 0 {
        out.push_str(&format!("  ... ({skipped} lines omitted)\n"));
    }
    if kept == 0 {
        // Non-code data/markdown file: keep head + tail
        out.clear();
        out.push_str(&format!("[head/tail of {rel} ({total} lines)]\n"));
        let head_n = total.min(20);
        for (i, line) in lines.iter().take(head_n).enumerate() {
            out.push_str(&format!("{}| {}\n", i + 1, line));
        }
        if total > 30 {
            out.push_str(&format!("  ... ({} lines omitted)\n", total - 30));
            for (i, line) in lines.iter().enumerate().skip(total - 10) {
                out.push_str(&format!("{}| {}\n", i + 1, line));
            }
        }
    }
    out
}

fn is_diagnostic_signal_line(trimmed: &str) -> bool {
    const NEEDLES: &[&str] = &[
        "FAIL",
        "ERROR",
        "Error",
        "error:",
        "error[",
        "AssertionError",
        "assert",
        "Traceback",
        "panicked",
        "expected",
        "Expected",
        "!= ",
        "rejected",
        "failed",
        "Exception",
    ];
    !trimmed.is_empty() && NEEDLES.iter().any(|n| trimmed.contains(n))
}

pub fn distill_check_output(stdout: &str, stderr: &str) -> String {
    let clean_out = strip_ansi(stdout);
    let clean_err = strip_ansi(stderr);
    let mut combined = String::with_capacity(clean_out.len() + clean_err.len() + 2);
    if !clean_err.trim().is_empty() {
        combined.push_str(clean_err.trim_end());
        combined.push('\n');
    }
    if !clean_out.trim().is_empty() {
        combined.push_str(clean_out.trim_end());
    }
    if combined.len() <= DISTILL_MAX_BYTES {
        return combined.trim().to_string();
    }

    let lines: Vec<&str> = combined.lines().collect();
    let total = lines.len();
    let mut signal = String::with_capacity(DISTILL_MAX_BYTES + 128);
    let mut kept = 0usize;

    for line in &lines {
        let trimmed = line.trim();
        if is_diagnostic_signal_line(trimmed) {
            if signal.len() + trimmed.len() + 1 > DISTILL_MAX_BYTES {
                break;
            }
            signal.push_str(trimmed);
            signal.push('\n');
            kept += 1;
        }
    }

    if kept == 0 || signal.len() < 400 {
        let start = total.saturating_sub(12);
        for line in &lines[start..] {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if signal.len() + trimmed.len() + 1 > DISTILL_MAX_BYTES {
                break;
            }
            signal.push_str(trimmed);
            signal.push('\n');
        }
    }

    let omitted = total.saturating_sub(kept);
    if omitted > 0 {
        signal.push_str(&format!("[distilled: {omitted} noisy lines omitted]"));
    }
    signal.trim().to_string()
}
