use std::borrow::Cow;
use std::fmt::Write as _;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::util::non_empty;

const FILE_LIMIT_BYTES: u64 = 256 * 1024;
const TOTAL_LIMIT_BYTES: u64 = 512 * 1024;

pub(crate) struct FileContext {
    pub(crate) path: PathBuf,
    pub(crate) contents: String,
}

fn read_error(path: &Path, error: impl std::fmt::Display) -> String {
    format!("failed to read {}: {error}", path.display())
}

fn require_regular_file(path: &Path, metadata: &Metadata) -> Result<(), String> {
    if metadata.is_file() {
        Ok(())
    } else {
        Err(read_error(path, "not a regular file"))
    }
}

pub(crate) fn load_files(paths: &[PathBuf]) -> Result<Vec<FileContext>, String> {
    let mut total = 0u64;
    let mut files = Vec::with_capacity(paths.len());

    for path in paths {
        // Check metadata before opening so named pipes / devices do not block on open.
        let metadata = fs::metadata(path).map_err(|error| read_error(path, error))?;
        require_regular_file(path, &metadata)?;
        if metadata.len() > FILE_LIMIT_BYTES {
            return Err(file_too_large(path, metadata.len()));
        }

        let file = File::open(path).map_err(|error| read_error(path, error))?;
        let metadata = file.metadata().map_err(|error| read_error(path, error))?;
        require_regular_file(path, &metadata)?;

        let cap = FILE_LIMIT_BYTES
            .min(TOTAL_LIMIT_BYTES.saturating_sub(total))
            .saturating_add(1);
        let mut bytes = Vec::with_capacity(metadata.len().min(cap) as usize);
        file.take(cap)
            .read_to_end(&mut bytes)
            .map_err(|error| read_error(path, error))?;

        let size = bytes.len() as u64;
        if size > FILE_LIMIT_BYTES {
            return Err(file_too_large(path, size));
        }
        if total + size > TOTAL_LIMIT_BYTES {
            return Err(format!(
                "attachments exceed the {TOTAL_LIMIT_BYTES} byte total limit"
            ));
        }
        total += size;

        let contents = String::from_utf8(bytes).map_err(|_| read_error(path, "not valid UTF-8"))?;
        files.push(FileContext {
            path: path.clone(),
            contents,
        });
    }

    Ok(files)
}

fn file_too_large(path: &Path, size: u64) -> String {
    format!(
        "{} is {size} bytes; the limit is {FILE_LIMIT_BYTES} bytes per file (attach a trimmed excerpt instead)",
        path.display()
    )
}

pub(crate) fn compose_question(question: Option<&str>, files: &[FileContext]) -> String {
    let question = question.and_then(non_empty);
    let capacity = question.map_or(0, str::len)
        + files
            .iter()
            .map(|file| file.contents.len() + 32)
            .sum::<usize>();
    let mut output = String::with_capacity(capacity);

    if let Some(question) = question {
        output.push_str(question);
    }

    for file in files {
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        let label = format!("File: {}", file.path.display());
        let contents = file.contents.trim_end();
        let fence_len = longest_backtick_run(contents).max(2) + 1;
        output.push_str(&sanitize_label(&label));
        output.push('\n');
        push_backticks(&mut output, fence_len);
        output.push('\n');
        output.push_str(contents);
        output.push('\n');
        push_backticks(&mut output, fence_len);
    }

    output
}

fn push_backticks(out: &mut String, count: usize) {
    let _ = write!(out, "{:`<count$}", "");
}

fn sanitize_label(label: &str) -> Cow<'_, str> {
    if !label
        .chars()
        .any(|character| character.is_control() || character == '`')
    {
        return Cow::Borrowed(label);
    }
    Cow::Owned(
        label
            .chars()
            .map(|character| {
                if character.is_control() || character == '`' {
                    ' '
                } else {
                    character
                }
            })
            .collect(),
    )
}

fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for &byte in text.as_bytes() {
        if byte == b'`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn file(path: &str, contents: &str) -> FileContext {
        FileContext {
            path: PathBuf::from(path),
            contents: contents.to_string(),
        }
    }

    #[test]
    fn appends_files_to_question_prompts() {
        assert_eq!(
            compose_question(Some("explain this"), &[file("main.rs", "fn main() {}\n")]),
            "explain this\n\nFile: main.rs\n```\nfn main() {}\n```"
        );
        assert_eq!(
            compose_question(None, &[file("build.log", "boom\n")]),
            "File: build.log\n```\nboom\n```"
        );
    }

    #[test]
    fn loads_named_files() {
        let path =
            std::env::temp_dir().join(format!("huh-context-test-{}.txt", std::process::id()));
        fs::write(&path, "contents").unwrap();
        let files = load_files(std::slice::from_ref(&path)).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].contents, "contents");
    }

    #[test]
    fn empty_question_without_files_is_empty() {
        assert!(compose_question(None, &[]).is_empty());
    }
}
