use crate::models::ExtensionKind;

/// A plugin's files as the one text the rules read: each file under a
/// `// === path ===` marker line, which [`source_files`] splits on again.
pub(crate) fn join_source_files(files: impl IntoIterator<Item = (String, String)>) -> String {
    files
        .into_iter()
        .map(|(path, content)| format!("// === {path} ===\n{content}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The files in `content`; content without marker lines is a single file.
pub(super) fn source_files(content: &str) -> Vec<String> {
    let mut files = vec![String::new()];
    for line in content.lines() {
        if line.starts_with("// === ") && line.ends_with(" ===") {
            files.push(String::new());
        } else if let Some(file) = files.last_mut() {
            file.push_str(line);
            file.push('\n');
        }
    }
    files
}

/// Which lines of `content` the rules skip. In the prose of a skill or a
/// hook, a fenced code block or a blockquote shows an example. A plugin's
/// content is its source code, so no line of it is skipped.
pub(super) fn descriptive_line_mask(content: &str, kind: ExtensionKind) -> Vec<bool> {
    if kind == ExtensionKind::Plugin {
        return vec![false; content.lines().count()];
    }
    let mut mask = Vec::new();
    let mut in_code_fence = false;
    for line in content.lines() {
        let trimmed = line.trim();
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
