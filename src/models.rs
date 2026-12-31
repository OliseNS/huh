use std::io::{self, IsTerminal};

use serde::Deserialize;

use crate::{api, config, picker};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelInfo {
    pub(crate) id: String,
    pub(crate) name: String,
}

impl ModelInfo {
    pub(crate) fn label(&self) -> String {
        if self.name.is_empty() || self.name == self.id {
            self.id.clone()
        } else {
            format!("{} ({})", self.id, self.name)
        }
    }
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
    #[serde(default)]
    name: String,
}

pub(crate) fn fetch_models() -> Result<Vec<ModelInfo>, String> {
    let agent = api::agent();
    let url = format!("{}/models", api::BASE_URL);
    let mut response = agent
        .get(&url)
        .header("Accept", "application/json")
        .call()
        .map_err(|error| format!("failed to fetch models: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "failed to fetch models: HTTP {}",
            response.status()
        ));
    }
    let text = response
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_string()
        .map_err(|error| format!("failed to fetch models: {error}"))?;
    parse_models(&text)
}

pub(crate) fn parse_models(text: &str) -> Result<Vec<ModelInfo>, String> {
    let response: ModelsResponse =
        serde_json::from_str(text).map_err(|error| format!("bad models response: {error}"))?;
    let mut models: Vec<ModelInfo> = response
        .data
        .into_iter()
        .map(|entry| ModelInfo {
            name: if entry.name.is_empty() {
                entry.id.clone()
            } else {
                entry.name
            },
            id: entry.id,
        })
        .filter(|model| !model.id.is_empty())
        .collect();
    models.sort_by(|left, right| left.id.cmp(&right.id));
    models.dedup_by(|left, right| left.id == right.id);
    if models.is_empty() {
        return Err("no models returned by OpenRouter".to_string());
    }
    Ok(models)
}

pub(crate) fn filter_models(models: &[ModelInfo], filter: &str) -> Vec<ModelInfo> {
    let needle = filter.trim().to_lowercase();
    if needle.is_empty() {
        return models.to_vec();
    }
    models
        .iter()
        .filter(|model| {
            model.id.to_lowercase().contains(&needle) || model.name.to_lowercase().contains(&needle)
        })
        .cloned()
        .collect()
}

pub(crate) fn run(rest: &[String]) -> Result<(), String> {
    let filter = rest.join(" ");
    let models = filter_models(&fetch_models()?, &filter);
    if models.is_empty() {
        return Err(format!("no models match '{filter}'"));
    }

    let interactive =
        filter.trim().is_empty() && io::stdin().is_terminal() && io::stderr().is_terminal();
    if interactive {
        let id = picker::pick_model(&models, "Pick a model to save as your default:")?;
        let path = config::set_default_model(&id)?;
        println!("Default model set to {id} (saved in {})", path.display());
        if config::env_model().is_some() {
            eprintln!("note: HUH_MODEL is set and overrides the saved default");
        }
    } else {
        for model in &models {
            println!("{}\t{}", model.id, model.name);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sorts_and_dedupes_models() {
        let text = r#"{"data":[
            {"id":"vendor/zeta","name":"Zeta"},
            {"id":"openai/gpt-oss-120b","name":"OpenAI: gpt-oss-120b"},
            {"id":"vendor/zeta","name":"Zeta duplicate"},
            {"id":"vendor/alpha"}
        ]}"#;
        let models = parse_models(text).unwrap();
        let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["openai/gpt-oss-120b", "vendor/alpha", "vendor/zeta"]
        );
        assert_eq!(models[1].name, "vendor/alpha");
    }

    #[test]
    fn filters_models_by_id_or_name_case_insensitively() {
        let models = vec![
            ModelInfo {
                id: "openai/gpt-oss-120b".to_string(),
                name: "OpenAI: gpt-oss-120b".to_string(),
            },
            ModelInfo {
                id: "anthropic/claude-opus".to_string(),
                name: "Anthropic: Claude".to_string(),
            },
        ];
        assert_eq!(filter_models(&models, "GPT-OSS").len(), 1);
        assert_eq!(filter_models(&models, "claude").len(), 1);
        assert_eq!(filter_models(&models, "").len(), 2);
        assert!(filter_models(&models, "nope").is_empty());
    }

    #[test]
    fn labels_include_the_exact_id() {
        let model = ModelInfo {
            id: "openai/gpt-oss-120b".to_string(),
            name: "OpenAI: gpt-oss-120b".to_string(),
        };
        assert_eq!(model.label(), "openai/gpt-oss-120b (OpenAI: gpt-oss-120b)");
        let plain = ModelInfo {
            id: "vendor/alpha".to_string(),
            name: "vendor/alpha".to_string(),
        };
        assert_eq!(plain.label(), "vendor/alpha");
    }
}
