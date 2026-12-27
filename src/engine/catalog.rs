//! 节点目录：由 `src/catalog.json` 编译期嵌入，Rust 引擎与前端共享同一份定义。

use serde::Deserialize;
use serde_json::Value;
use std::sync::OnceLock;

#[derive(Clone, Debug, Deserialize)]
pub struct Catalog {
    pub version: u32,
    pub nodes: Vec<CatalogNode>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogNode {
    #[serde(rename = "type")]
    pub ty: String,
    pub name: String,
    pub package: String,
    pub category: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub structural: bool,
    #[serde(default, rename = "noBypass")]
    pub no_bypass: bool,
    #[serde(default)]
    pub inputs: Vec<CatalogPort>,
    #[serde(default)]
    pub outputs: Vec<CatalogPort>,
    #[serde(default)]
    pub params: Vec<CatalogParam>,
    #[serde(default)]
    pub summary: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogPort {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogParam {
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_kind")]
    pub r#type: String,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub step: Option<f64>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub options: Option<Vec<Value>>,
    #[serde(default, alias = "optionLabels", alias = "option_label")]
    pub option_labels: Option<Vec<String>>,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub r#mod: Option<bool>,
}

impl CatalogParam {
    /// 该调节参数是否暴露控制输入端口，可被节点连线调制。
    pub fn is_mod(&self) -> bool {
        self.r#mod.unwrap_or(false)
    }

    pub fn option_label(&self, idx: usize) -> String {
        if let Some(ls) = &self.option_labels {
            if let Some(l) = ls.get(idx) {
                return l.clone();
            }
        }
        self.options
            .as_ref()
            .and_then(|o| o.get(idx))
            .map(value_label)
            .unwrap_or_default()
    }
}

pub fn value_label(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else {
                format!("{}", n.as_f64().unwrap_or(0.0))
            }
        }
        Value::Bool(b) => if *b { "true".into() } else { "false".into() },
        other => other.to_string(),
    }
}

fn default_kind() -> String {
    "float".into()
}

const CATALOG_JSON: &str = include_str!("../../src/catalog.json");

static CATALOG: OnceLock<Catalog> = OnceLock::new();

pub fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(|| {
        serde_json::from_str(CATALOG_JSON).expect("embedded catalog.json must be valid")
    })
}

pub fn node_def(ty: &str) -> Option<&'static CatalogNode> {
    catalog().nodes.iter().find(|n| n.ty == ty)
}
