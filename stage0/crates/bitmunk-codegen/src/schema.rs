use serde_json::{json, Map, Value};

/// Minimal field description for generating compile-time JSON Schema strings.
#[derive(Debug, Clone)]
pub struct SchemaField {
    pub name: String,
    pub ty_schema: Value,
    pub doc: Option<String>,
    pub range_min: Option<f64>,
    pub range_max: Option<f64>,
    pub required: bool,
}

/// Minimal enum variant description for generating compile-time JSON Schema strings.
#[derive(Debug, Clone)]
pub struct SchemaVariant {
    pub name: String,
    pub doc: Option<String>,
    pub payload_schemas: Vec<Value>,
    pub struct_fields: Vec<SchemaField>,
}

/// Produce a JSON Schema object for a primitive or built-in type name.
pub fn primitive_json_schema(name: &str) -> Value {
    match name {
        "Int" | "Byte" => json!({ "type": "integer" }),
        "Float" => json!({ "type": "number" }),
        "Decimal" | "Str" | "Char" | "Uuid" | "StrBuf" | "ByteBuf" | "Bytes" => {
            json!({ "type": "string" })
        }
        "Bool" => json!({ "type": "boolean" }),
        "Duration" | "Instant" => json!({ "type": "integer" }),
        "Unit" => json!({ "type": "null" }),
        "Json" => json!({}),
        _ => json!({ "type": "object" }),
    }
}

/// Produce a JSON Schema for a `Score<MIN, MAX>` integer range type.
pub fn score_json_schema(min: i128, max: i128) -> Value {
    json!({
        "type": "integer",
        "minimum": min,
        "maximum": max
    })
}

/// Produce a JSON Schema for a struct type.
pub fn struct_json_schema(name: &str, doc: Option<&str>, fields: &[SchemaField]) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for f in fields {
        let mut fschema = f.ty_schema.clone();
        if let Some(obj) = fschema.as_object_mut() {
            if let Some(ref d) = f.doc {
                if !d.is_empty() {
                    obj.insert("description".to_string(), Value::String(d.clone()));
                }
            }
            if let Some(min) = f.range_min {
                obj.insert("minimum".to_string(), json!(min));
            }
            if let Some(max) = f.range_max {
                obj.insert("maximum".to_string(), json!(max));
            }
        }
        props.insert(f.name.clone(), fschema);
        if f.required {
            required.push(Value::String(f.name.clone()));
        }
    }
    let mut out = Map::new();
    out.insert("title".to_string(), Value::String(name.to_string()));
    if let Some(d) = doc {
        if !d.is_empty() {
            out.insert("description".to_string(), Value::String(d.to_string()));
        }
    }
    out.insert("type".to_string(), Value::String("object".to_string()));
    out.insert("properties".to_string(), Value::Object(props));
    out.insert("required".to_string(), Value::Array(required));
    out.insert("additionalProperties".to_string(), Value::Bool(false));
    Value::Object(out)
}

/// Produce a JSON Schema for an enum type.
/// Payload-less finite enums emit `{ "type": "string", "enum": [...] }`.
/// Tagged enums with payloads emit `{ "oneOf": [...] }`.
pub fn enum_json_schema(name: &str, doc: Option<&str>, variants: &[SchemaVariant]) -> Value {
    let all_unit = variants
        .iter()
        .all(|v| v.payload_schemas.is_empty() && v.struct_fields.is_empty());

    let mut out = Map::new();
    out.insert("title".to_string(), Value::String(name.to_string()));
    if let Some(d) = doc {
        if !d.is_empty() {
            out.insert("description".to_string(), Value::String(d.to_string()));
        }
    }

    if all_unit {
        out.insert("type".to_string(), Value::String("string".to_string()));
        let enum_vals: Vec<Value> = variants
            .iter()
            .map(|v| Value::String(v.name.clone()))
            .collect();
        out.insert("enum".to_string(), Value::Array(enum_vals));
    } else {
        let mut branches = Vec::with_capacity(variants.len());
        for v in variants {
            if !v.struct_fields.is_empty() {
                let mut props = Map::new();
                let mut req = vec![Value::String("tag".to_string())];
                props.insert("tag".to_string(), json!({ "const": v.name }));
                for f in &v.struct_fields {
                    props.insert(f.name.clone(), f.ty_schema.clone());
                    if f.required {
                        req.push(Value::String(f.name.clone()));
                    }
                }
                let mut obj = Map::new();
                if let Some(ref d) = v.doc {
                    if !d.is_empty() {
                        obj.insert("description".to_string(), Value::String(d.clone()));
                    }
                }
                obj.insert("type".to_string(), Value::String("object".to_string()));
                obj.insert("properties".to_string(), Value::Object(props));
                obj.insert("required".to_string(), Value::Array(req));
                obj.insert("additionalProperties".to_string(), Value::Bool(false));
                branches.push(Value::Object(obj));
            } else if v.payload_schemas.is_empty() {
                let mut obj = Map::new();
                if let Some(ref d) = v.doc {
                    if !d.is_empty() {
                        obj.insert("description".to_string(), Value::String(d.clone()));
                    }
                }
                obj.insert("type".to_string(), Value::String("string".to_string()));
                obj.insert("const".to_string(), Value::String(v.name.clone()));
                branches.push(Value::Object(obj));
            } else {
                let mut obj = Map::new();
                if let Some(ref d) = v.doc {
                    if !d.is_empty() {
                        obj.insert("description".to_string(), Value::String(d.clone()));
                    }
                }
                let mut props = Map::new();
                props.insert("tag".to_string(), json!({ "const": v.name }));
                if v.payload_schemas.len() == 1 {
                    props.insert("value".to_string(), v.payload_schemas[0].clone());
                    obj.insert("type".to_string(), Value::String("object".to_string()));
                    obj.insert("properties".to_string(), Value::Object(props));
                    obj.insert("required".to_string(), json!(["tag", "value"]));
                } else {
                    props.insert(
                        "values".to_string(),
                        json!({
                            "type": "array",
                            "prefixItems": v.payload_schemas,
                            "minItems": v.payload_schemas.len(),
                            "maxItems": v.payload_schemas.len()
                        }),
                    );
                    obj.insert("type".to_string(), Value::String("object".to_string()));
                    obj.insert("properties".to_string(), Value::Object(props));
                    obj.insert("required".to_string(), json!(["tag", "values"]));
                }
                obj.insert("additionalProperties".to_string(), Value::Bool(false));
                branches.push(Value::Object(obj));
            }
        }
        out.insert("oneOf".to_string(), Value::Array(branches));
    }

    Value::Object(out)
}

/// Produce a deterministic canonical JSON string from a schema `Value`.
pub fn stringify_schema(val: &Value) -> String {
    serde_json::to_string(val).unwrap_or_else(|_| "{}".to_string())
}
