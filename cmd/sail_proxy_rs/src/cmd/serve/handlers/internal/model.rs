use anyhow::Context;

use crate::platform::sail;

pub struct Model {
  pub id: String,
  pub lora: Option<String>,
  pub tier: Option<sail::CompletionWindow>,
  pub background: bool,
}

/// Parses `model_id?lora=<name>&tier=<asap|balanced|flex>&mode=background`; every parameter is optional.
pub fn parse_model(input: &str) -> anyhow::Result<Model> {
  let (id, query) = input.split_once('?').unwrap_or((input, ""));
  let mut model = Model {
    id: id.to_string(),
    lora: None,
    tier: None,
    background: false,
  };

  let mut url = reqwest::Url::parse("model:")?;
  url.set_query(Some(query));
  for (key, value) in url.query_pairs() {
    let duplicate = match key.as_ref() {
      "lora" => model.lora.replace(value.into_owned()).is_some(),
      "tier" => {
        let tier = serde_json::from_value(value.into()).context("invalid model parameter: tier")?;
        model.tier.replace(tier).is_some()
      }
      "mode" if value == "background" => std::mem::replace(&mut model.background, true),
      _ => anyhow::bail!("unsupported model parameter: {key}={value}"),
    };
    anyhow::ensure!(!duplicate, "duplicate model parameter: {key}");
  }
  Ok(model)
}
