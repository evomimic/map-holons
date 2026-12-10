use map_schema_tool::tdl_compiler::compile_input_string;
use map_schema_tool::decompile_input_string;
use serde_json::{json, Value};

#[test]
fn plain_array_literals_round_trip_mechanically_and_relationship_lists_stay_references() {
    let source = r#"schema Example
instance Sample {
  type Record.HolonType
  Strings ["a", "", "a"]
  Booleans [true, false]
  Integers [-9223372036854775808, 9223372036854775807]
  Tokens ["Nursery", "LineageRegistry"]
  Bytes [[0,255], []]
  Empty []
  relationships {
    Related -> [First, Second]
  }
}
"#;
    let compiled = compile_input_string(source,"arrays.tdl").unwrap();
    let model: Value = serde_json::from_str(&compiled).unwrap();
    let sample = model["holons"].as_array().unwrap().iter().find(|h| h["key"] == "Sample").unwrap();
    assert_eq!(sample["properties"]["Strings"],json!(["a","","a"]));
    assert_eq!(sample["properties"]["Tokens"],json!(["Nursery","LineageRegistry"]));
    assert_eq!(sample["properties"]["Bytes"],json!([[0,255],[]]));
    assert_eq!(sample["properties"]["Empty"],json!([])); // Source conversion does not erase invalid assignments.
    assert!(sample["relationships"].as_array().unwrap().iter().any(|r| r["name"] == "Related"));
    let decompiled = decompile_input_string(&compiled,"arrays.json").unwrap();
    let round_trip: Value = serde_json::from_str(&compile_input_string(&decompiled,"arrays.tdl").unwrap()).unwrap();
    let sample_again = round_trip["holons"].as_array().unwrap().iter().find(|h| h["key"] == "Sample").unwrap();
    assert_eq!(sample_again,sample);
}
