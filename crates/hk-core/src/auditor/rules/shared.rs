/// A plugin's files as the one text the rules read: each file under a
/// `// === path ===` marker line, which [`source_files`] splits on again.
pub(crate) fn join_source_files(files: impl IntoIterator<Item = (String, String)>) -> String {
    files
        .into_iter()
        .map(|(path, content)| format!("// === {path} ===\n{content}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn starts_a_file(line: &str) -> bool {
    line.starts_with("// === ") && line.ends_with(" ===")
}

/// The files in `content`; content without marker lines is a single file.
pub(super) fn source_files(content: &str) -> Vec<String> {
    let mut files = vec![String::new()];
    for line in content.lines() {
        if starts_a_file(line) {
            files.push(String::new());
        } else if let Some(file) = files.last_mut() {
            file.push_str(line);
            file.push('\n');
        }
    }
    files
}

pub(super) fn descriptive_line_mask(content: &str) -> Vec<bool> {
    let mut mask = Vec::new();
    let mut in_code_fence = false;
    for line in content.lines() {
        let trimmed = line.trim();
        // A fence left open in one file must not hide the files after it.
        if starts_a_file(line) {
            in_code_fence = false;
        }
        if trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            mask.push(true);
        } else if in_code_fence || trimmed.starts_with('>') {
            mask.push(true);
        } else {
            mask.push(false);
        }
    }
    mask
}
