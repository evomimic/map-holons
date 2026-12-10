use base_types::{BaseValue, MapBoolean, MapBytes, MapEnumValue, MapInteger, ValueArray};
use serde_json::{json, Value};

#[test]
fn arrays_preserve_kind_order_duplicates_and_exact_integer_bytes() {
    for (array, wire) in [
        (
            ValueArray::String(vec!["".into(), "a".into(), "a".into()]),
            json!({"String":["","a","a"]}),
        ),
        (
            ValueArray::Boolean(vec![MapBoolean(false), MapBoolean(true)]),
            json!({"Boolean":[false,true]}),
        ),
        (
            ValueArray::Integer(vec![MapInteger(i64::MIN), MapInteger(i64::MAX)]),
            json!({"Integer":[i64::MIN,i64::MAX]}),
        ),
        (
            ValueArray::Enum(vec![
                MapEnumValue("Nursery".into()),
                MapEnumValue("LineageRegistry".into()),
            ]),
            json!({"Enum":["Nursery","LineageRegistry"]}),
        ),
        (
            ValueArray::Bytes(vec![MapBytes(vec![0, 255]), MapBytes(vec![])]),
            json!({"Bytes":[[0,255],[]]}),
        ),
    ] {
        let value = BaseValue::ArrayValue(array);
        let expected = json!({"ArrayValue":wire});
        assert_eq!(serde_json::to_value(&value).unwrap(), expected);
        assert_eq!(serde_json::from_value::<BaseValue>(expected).unwrap(), value);
    }
    assert_ne!(json!({"ArrayValue":{"String":["a"]}}), json!({"ArrayValue":{"Enum":["a"]}}));
    let ordered = ValueArray::Integer(vec![MapInteger(1), MapInteger(2)]);
    assert_ne!(ordered, ValueArray::Integer(vec![MapInteger(2), MapInteger(1)]));
    assert!(!ordered.has_duplicates());
    assert!(ValueArray::Bytes(vec![MapBytes(vec![]), MapBytes(vec![])]).has_duplicates());
}

#[test]
fn scalar_json_encodings_remain_unchanged() {
    for wire in [
        json!({"StringValue":"hello"}),
        json!({"BooleanValue":false}),
        json!({"IntegerValue":42}),
        json!({"EnumValue":"Nursery"}),
        json!({"BytesValue":[1,2,255]}),
    ] {
        let value: BaseValue = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(value).unwrap(), wire);
    }
}

#[test]
fn empty_shapes_decode_but_invalid_shapes_and_unbounded_collections_do_not() {
    let empty: BaseValue = serde_json::from_value(json!({"ArrayValue":{"Enum":[]}})).unwrap();
    assert!(matches!(empty, BaseValue::ArrayValue(array) if array.is_empty()));
    for shape in [
        json!({"String":[null]}),
        json!({"Integer":[1,"2"]}),
        json!({"Integer":[1.5]}),
        json!({"String":[["a"]]}),
        json!({"Bytes":[[256]]}),
        json!({"Bytes":[[-1]]}),
        json!({"Unknown":[1]}),
        json!({"String":[],"Enum":[]}),
        json!({"Integer":vec![0;1025]}),
    ] {
        assert!(serde_json::from_value::<BaseValue>(json!({"ArrayValue":shape})).is_err());
    }
    let kinds: Vec<Value> = vec![
        json!({"BytesValue":[1,2]}),
        json!({"ArrayValue":{"Integer":[1,2]}}),
        json!({"ArrayValue":{"Bytes":[[1,2]]}}),
    ];
    let decoded: Vec<BaseValue> =
        kinds.into_iter().map(|v| serde_json::from_value(v).unwrap()).collect();
    for (i, left) in decoded.iter().enumerate() {
        for right in &decoded[i + 1..] {
            assert_ne!(left, right);
            assert_ne!(left.into_bytes(), right.into_bytes());
        }
    }
}
