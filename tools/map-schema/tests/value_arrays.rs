use map_schema_tool::decompile_input_string;
use map_schema_tool::tdl_compiler::compile_input_string;
use serde_json::{json, Value};

#[test]
fn explicit_literals_round_trip_without_descriptors_and_relationship_lists_stay_references() {
    let source = r#"schema Example
instance Sample {
  type Unresolved.Record
  Strings ["a", "", "a"]
  Booleans [true, false]
  Integers [-9223372036854775808, 9223372036854775807]
  Tokens [enum("Nursery"), enum(" unknown ")]
  Bytes [bytes([0,255]), bytes([])]
  Token enum ( "Version" )
  Digest bytes ( [1,2] )
  properties {
    DefaultValue: [enum("Version"), enum("Lineage")]
  }
  relationships {
    Related -> [First, Second]
  }
}
"#;
    let compiled = compile_input_string(source, "arrays.tdl").unwrap();
    let model: Value = serde_json::from_str(&compiled).unwrap();
    let sample = model["holons"].as_array().unwrap().iter().find(|h| h["key"] == "Sample").unwrap();
    assert_eq!(sample["properties"]["Strings"], json!(["a", "", "a"]));
    assert_eq!(
        sample["properties"]["Tokens"],
        json!([{"EnumValue":"Nursery"},{"EnumValue":" unknown "}])
    );
    assert_eq!(sample["properties"]["Bytes"], json!([{"BytesValue":[0,255]},{"BytesValue":[]}]));
    assert_eq!(sample["properties"]["Token"], json!({"EnumValue":"Version"}));
    assert_eq!(sample["properties"]["Digest"], json!({"BytesValue":[1,2]}));
    assert_eq!(
        sample["properties"]["DefaultValue"],
        json!([{"EnumValue":"Version"},{"EnumValue":"Lineage"}])
    );
    assert!(sample["relationships"].as_array().unwrap().iter().any(|r| r["name"] == "Related"));
    let decompiled = decompile_input_string(&compiled, "arrays.json").unwrap();
    assert!(decompiled.contains("enum(\" unknown \")"));
    assert!(decompiled.contains("bytes([])"));
    let round_trip: Value =
        serde_json::from_str(&compile_input_string(&decompiled, "arrays.tdl").unwrap()).unwrap();
    let sample_again =
        round_trip["holons"].as_array().unwrap().iter().find(|h| h["key"] == "Sample").unwrap();
    assert_eq!(sample_again, sample);
}

#[test]
fn invalid_literal_shapes_cannot_be_lowered_or_guessed_from_descriptors() {
    for literal in [
        "[]",
        "[[1,2]]",
        "[enum(\"Version\"),\"Version\"]",
        "[1,true]",
        "bytes([256])",
        "bytes([-1])",
        "bytes([1.0])",
        "bytes([\"1\"])",
        "enum(1)",
        "enum(\"x\") trailing",
        "null",
        "9223372036854775808",
        "1.5",
        "{\"EnumValue\":\"x\"}",
    ] {
        let source = format!(
            "schema Example\ninstance Sample {{\n type Unresolved.Record\n Foo {literal}\n}}\n"
        );
        assert!(compile_input_string(&source, "invalid.tdl").is_err(), "accepted {literal}");
    }
}

#[test]
fn malformed_array_literals_retain_the_element_location() {
    let source =
        "schema S\ninstance H {\n type Unresolved.Record\n Foo [bytes([1]),bytes([256])]\n}\n";
    let error = compile_input_string(source, "bad-bytes.tdl").unwrap_err();
    let detail = format!("{error:#}");
    assert!(detail.contains("array element 1"), "{detail}");
    assert!(detail.contains("byte 0"), "{detail}");
}

#[test]
fn opaque_bundle_metadata_keeps_its_existing_json_grammar() {
    let source = "meta {\n load_with: []\n details: {\"producer\":\"test\",\"extra\":null}\n}\nschema S\ninstance H {\n type Unresolved.Record\n Foo enum(\"Version\")\n}\n";
    let compiled = compile_input_string(source, "metadata.tdl").unwrap();
    let model: Value = serde_json::from_str(&compiled).unwrap();
    assert_eq!(model["meta"]["load_with"], json!([]));
    assert_eq!(model["meta"]["details"], json!({"producer":"test","extra":null}));
    let tdl = decompile_input_string(&compiled, "metadata.json").unwrap();
    let round_trip: Value =
        serde_json::from_str(&compile_input_string(&tdl, "metadata.tdl").unwrap()).unwrap();
    assert_eq!(round_trip["meta"], model["meta"]);
}
