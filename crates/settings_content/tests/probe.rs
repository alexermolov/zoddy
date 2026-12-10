use settings_content::{
    EditPredictionPromptFormatContent, OllamaEditPredictionSettingsContent, parse_json,
};

#[test]
fn probe_ollama_prompt_format() {
    let json = r#"{
      "api_url": "http://localhost:11434",
      "model": "qwen2.5-coder:7b-base",
      "prompt_format": "infer",
      "max_output_tokens": 64,
      "prediction_debounce": 0
    }"#;

    let (value, status) = parse_json::<OllamaEditPredictionSettingsContent>(json);
    println!("status: {status:?}");
    let value = value.expect("should parse");
    println!("value: {value:?}");
    assert!(matches!(
        value.prompt_format,
        Some(EditPredictionPromptFormatContent::Infer)
    ));
}
