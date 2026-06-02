use anyhow::{Context, Result};
use std::path::Path;

pub struct GameMetadata {
    pub title_id: String,
    pub title_name: String,
}

pub fn read_param_json(path: &Path) -> Result<GameMetadata> {
    let data = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let json: serde_json::Value =
        serde_json::from_str(&data).context("failed to parse param.json")?;

    let title_id = json["titleId"]
        .as_str()
        .context("titleId not found in param.json")?
        .to_string();

    let default_lang = json["localizedParameters"]["defaultLanguage"]
        .as_str()
        .unwrap_or("en-US");

    let title_name = json["localizedParameters"][default_lang]["titleName"]
        .as_str()
        .unwrap_or("")
        .to_string();

    Ok(GameMetadata {
        title_id,
        title_name,
    })
}
