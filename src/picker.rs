use std::cmp::Ordering;
use std::fmt;
use std::path::PathBuf;

use inquire::autocompletion::{Autocomplete, Replacement};
use inquire::{CustomUserError, InquireError, Select, Text};

use crate::cli::FileSpec;
use crate::models::ModelInfo;
use crate::util::{is_interactive_tty, starts_with_ignore_case};

const MAX_SUGGESTIONS: usize = 20;
const PAGE_SIZE: usize = 10;

pub(crate) fn resolve_files(specs: &[FileSpec]) -> Result<Vec<PathBuf>, String> {
    specs
        .iter()
        .map(|spec| match spec {
            FileSpec::Path(path) => Ok(path.clone()),
            FileSpec::Pick => pick_file(),
        })
        .collect()
}

struct ModelOption<'a>(&'a ModelInfo);

impl fmt::Display for ModelOption<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt_label(f)
    }
}

pub(crate) fn pick_model(models: &[ModelInfo], message: &str) -> Result<String, String> {
    require_terminal("pass a model name explicitly instead")?;
    let options: Vec<ModelOption<'_>> = models.iter().map(ModelOption).collect();
    let chosen = Select::new(message, options)
        .with_page_size(15)
        .with_help_message("Type to filter · Enter selects · Esc cancels")
        .prompt()
        .map_err(prompt_error)?;
    Ok(chosen.0.id.clone())
}

pub(crate) fn ask_freetext_question() -> Result<String, String> {
    require_terminal("pass a question as an argument")?;
    loop {
        let answer = Text::new("Ask a question:")
            .with_help_message("Type your question, or Ctrl-C to cancel")
            .prompt()
            .map_err(prompt_error)?;
        if !answer.trim().is_empty() {
            return Ok(answer);
        }
    }
}

pub(crate) fn ask_question(files: &[PathBuf]) -> Result<String, String> {
    require_terminal("pass -f <path> and a question")?;
    let default = if files.len() == 1 {
        "Explain this file."
    } else {
        "Explain these files."
    };
    let message = match files {
        [file] => format!(
            "Ask about {}:",
            file.file_name()
                .unwrap_or(file.as_os_str())
                .to_string_lossy()
        ),
        _ => "Ask about these files:".to_string(),
    };

    Text::new(&message)
        .with_default(default)
        .with_help_message("Type your question, or press Enter for the default")
        .prompt()
        .map_err(prompt_error)
}

fn pick_file() -> Result<PathBuf, String> {
    require_terminal("pass -f <path> and a question")?;
    let mut initial = None;
    let mut notice = None;

    loop {
        let help = notice
            .take()
            .unwrap_or_else(|| "Type to filter · Tab completes · Enter selects".to_string());
        let mut prompt = Text::new("Attach a file:")
            .with_autocomplete(FileCompleter)
            .with_page_size(PAGE_SIZE)
            .with_help_message(&help);
        if let Some(value) = initial.as_deref() {
            prompt = prompt.with_initial_value(value);
        }

        let answer = prompt.prompt().map_err(prompt_error)?;
        let answer = answer.trim().to_string();
        match resolve_path(&answer) {
            Some(path) if path.is_dir() => {
                let dir = path.display().to_string();
                initial = Some(format!("{}/", dir.trim_end_matches('/')));
            }
            Some(path) => return Ok(path),
            None => {
                initial = Some(answer.clone());
                notice = Some(format!("No such file: {answer}"));
            }
        }
    }
}

fn resolve_path(answer: &str) -> Option<PathBuf> {
    let path = PathBuf::from(answer);
    if path.exists() {
        return Some(path);
    }
    let mut matches = suggestions(answer);
    if matches.len() == 1 {
        let path = PathBuf::from(matches.remove(0));
        if path.exists() {
            return Some(path);
        }
    }
    None
}

fn require_terminal(hint: &str) -> Result<(), String> {
    if is_interactive_tty() {
        Ok(())
    } else {
        Err(format!("interactive prompts need a terminal; {hint}"))
    }
}

fn prompt_error(error: InquireError) -> String {
    match error {
        InquireError::OperationCanceled | InquireError::OperationInterrupted => {
            "prompt cancelled".to_string()
        }
        other => format!("prompt failed: {other}"),
    }
}

#[derive(Clone)]
struct FileCompleter;

impl Autocomplete for FileCompleter {
    fn get_suggestions(&mut self, input: &str) -> Result<Vec<String>, CustomUserError> {
        Ok(suggestions(input))
    }

    fn get_completion(
        &mut self,
        input: &str,
        highlighted_suggestion: Option<String>,
    ) -> Result<Replacement, CustomUserError> {
        Ok(highlighted_suggestion
            .or_else(|| suggestions(input).into_iter().next())
            .map(Replacement::Some)
            .unwrap_or(Replacement::None))
    }
}

fn cmp_suggestion(left: &(bool, String), right: &(bool, String)) -> Ordering {
    right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1))
}

fn suggestions(input: &str) -> Vec<String> {
    let (dir, prefix, needle) = split(input);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let show_hidden = needle.starts_with('.');

    let mut matches: Vec<(bool, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let os_name = entry.file_name();
            let name = os_name.to_string_lossy();
            if (name.starts_with('.') && !show_hidden) || !starts_with_ignore_case(&name, needle) {
                return None;
            }
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            let suffix = if is_dir { "/" } else { "" };
            Some((is_dir, format!("{prefix}{name}{suffix}")))
        })
        .collect();

    if matches.len() > MAX_SUGGESTIONS {
        matches.select_nth_unstable_by(MAX_SUGGESTIONS, cmp_suggestion);
        matches.truncate(MAX_SUGGESTIONS);
    }
    matches.sort_by(cmp_suggestion);
    matches.into_iter().map(|(_, path)| path).collect()
}

fn split(input: &str) -> (PathBuf, &str, &str) {
    match input.rfind('/') {
        Some(index) => (
            PathBuf::from(&input[..=index]),
            &input[..=index],
            &input[index + 1..],
        ),
        None => (PathBuf::from("."), "", input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_path_into_directory_prefix_and_needle() {
        assert_eq!(split("src/ma"), (PathBuf::from("src/"), "src/", "ma"));
        assert_eq!(split("src/"), (PathBuf::from("src/"), "src/", ""));
        assert_eq!(split("main"), (PathBuf::from("."), "", "main"));
        assert_eq!(split("/etc/ho"), (PathBuf::from("/etc/"), "/etc/", "ho"));
    }

    #[test]
    fn lists_directories_first_and_filters_by_prefix() {
        let root = std::env::temp_dir().join(format!("huh-picker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("main.rs"), "").unwrap();
        std::fs::write(root.join("notes.txt"), "").unwrap();

        let prefix = format!("{}/", root.display());
        assert_eq!(
            suggestions(&format!("{prefix}m")),
            vec![format!("{prefix}main.rs")]
        );
        assert_eq!(
            suggestions(&prefix),
            vec![
                format!("{prefix}src/"),
                format!("{prefix}main.rs"),
                format!("{prefix}notes.txt")
            ]
        );
        assert_eq!(
            resolve_path(&format!("{prefix}ma")),
            Some(root.join("main.rs"))
        );
        assert_eq!(resolve_path(&format!("{prefix}s")), Some(root.join("src")));

        std::fs::remove_dir_all(root).unwrap();
    }
}
