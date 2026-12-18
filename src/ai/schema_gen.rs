use crate::frontend::types::{ObjectShape, PysType};
use crate::ir::hir::HirModule;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaTarget {
    Mcp,
    OpenAi,
    Gemini,
}

impl SchemaTarget {
    pub fn parse(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "openai" => SchemaTarget::OpenAi,
            "gemini" => SchemaTarget::Gemini,
            _ => SchemaTarget::Mcp,
        }
    }
}

fn pys_type_to_json_schema(ty: &PysType, target: SchemaTarget) -> Value {
    match ty {
        PysType::Int => json!({"type": "integer"}),
        PysType::Float => json!({"type": "number"}),
        PysType::Bool => json!({"type": "boolean"}),
        PysType::Str => json!({"type": "string"}),
        PysType::Bytes => json!({"type": "string", "contentEncoding": "base64"}),
        PysType::NoneType => json!({"type": "null"}),
        PysType::I64Array => json!({"type": "array", "items": {"type": "integer"}}),
        PysType::F64Array => json!({"type": "array", "items": {"type": "number"}}),
        PysType::List(inner) | PysType::Set(inner) => {
            json!({"type": "array", "items": pys_type_to_json_schema(inner, target)})
        }
        PysType::Dict(_, v) => {
            json!({"type": "object", "additionalProperties": pys_type_to_json_schema(v, target)})
        }
        PysType::Union(ts) => {
            let non_null: Vec<&PysType> = ts
                .iter()
                .filter(|t| !matches!(t, PysType::NoneType))
                .collect();
            let has_null = ts.iter().any(|t| matches!(t, PysType::NoneType));
            if non_null.len() == 1 && has_null {
                let mut base = pys_type_to_json_schema(non_null[0], target);
                if target == SchemaTarget::Gemini {
                    if let Value::Object(ref mut m) = base {
                        m.insert("nullable".to_string(), Value::Bool(true));
                    }
                    base
                } else {
                    json!({"anyOf": [base, {"type": "null"}]})
                }
            } else {
                let variants: Vec<Value> = ts
                    .iter()
                    .map(|t| pys_type_to_json_schema(t, target))
                    .collect();
                json!({"anyOf": variants})
            }
        }
        PysType::Object(shape) => shape_to_json_schema(shape, target),
        _ => json!({}),
    }
}

pub fn shape_to_json_schema(shape: &ObjectShape, target: SchemaTarget) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for f in &shape.fields {
        let mut field_schema = pys_type_to_json_schema(&f.ty, target);
        if let Some(doc) = &f.doc {
            if let Value::Object(ref mut m) = field_schema {
                m.insert("description".to_string(), Value::String(doc.clone()));
            }
        }
        props.insert(f.name.clone(), field_schema);
        // OpenAI strict mode requires all properties listed in `required`
        if target == SchemaTarget::OpenAi || (!f.has_default && !f.ty.is_optional()) {
            required.push(Value::String(f.name.clone()));
        }
    }
    let mut obj = Map::new();
    obj.insert("type".to_string(), Value::String("object".to_string()));
    obj.insert("properties".to_string(), Value::Object(props));
    obj.insert("required".to_string(), Value::Array(required));
    if target != SchemaTarget::Gemini {
        obj.insert("additionalProperties".to_string(), Value::Bool(false));
    }
    Value::Object(obj)
}

/// Synthesize provider-strict JSON Schemas for all `interface`s and typed functions in `HirModule`.
pub fn synthesize_module_schemas(hir: &HirModule, target: SchemaTarget) -> Value {
    let mut schemas = Map::new();
    for (name, shape) in &hir.interfaces {
        if !shape.is_inline {
            schemas.insert(name.clone(), shape_to_json_schema(shape, target));
        }
    }

    let mut tools = Vec::new();
    for hf in &hir.functions {
        if hf.name.starts_with('_') {
            continue;
        }
        let mut props = Map::new();
        let mut req = Vec::new();
        for p in &hf.sig.params {
            props.insert(p.name.clone(), pys_type_to_json_schema(&p.ty, target));
            if target == SchemaTarget::OpenAi || (!p.has_default && !p.ty.is_optional()) {
                req.push(Value::String(p.name.clone()));
            }
        }
        let mut params_obj = Map::new();
        params_obj.insert("type".to_string(), Value::String("object".to_string()));
        params_obj.insert("properties".to_string(), Value::Object(props));
        params_obj.insert("required".to_string(), Value::Array(req));
        if target != SchemaTarget::Gemini {
            params_obj.insert("additionalProperties".to_string(), Value::Bool(false));
        }

        let tool_entry = match target {
            SchemaTarget::OpenAi => json!({
                "type": "function",
                "function": {
                    "name": hf.name,
                    "description": hf.docstring.clone().unwrap_or_else(|| format!("Invoke {}", hf.name)),
                    "strict": true,
                    "parameters": Value::Object(params_obj),
                }
            }),
            SchemaTarget::Gemini => json!({
                "name": hf.name,
                "description": hf.docstring.clone().unwrap_or_else(|| format!("Invoke {}", hf.name)),
                "parameters": Value::Object(params_obj),
            }),
            SchemaTarget::Mcp => json!({
                "name": hf.name,
                "description": hf.docstring.clone().unwrap_or_else(|| format!("Invoke {}", hf.name)),
                "inputSchema": Value::Object(params_obj),
            }),
        };
        tools.push(tool_entry);
    }

    json!({
        "file": hir.file,
        "target": match target {
            SchemaTarget::Mcp => "mcp",
            SchemaTarget::OpenAi => "openai",
            SchemaTarget::Gemini => "gemini",
        },
        "interfaces": Value::Object(schemas),
        "tools": tools,
    })
}
