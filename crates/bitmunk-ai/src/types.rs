use indexmap::IndexMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecideKind {
    Noul,
    Choice,
    Score,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldSpec {
    pub name: String,
    pub type_name: String,
    pub doc: String,
    pub range: Option<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VariantSpec {
    pub name: String,
    pub doc: String,
    pub tag: u32,
    pub arity: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeSpec {
    pub name: String,
    pub is_primitive: bool,
    pub is_struct: bool,
    pub is_enum: bool,
    pub is_score: bool,
    pub fields: Vec<FieldSpec>,
    pub variants: Vec<VariantSpec>,
    pub score_range: Option<(f64, f64)>,
    pub json_schema: Option<String>,
}

impl TypeSpec {
    pub fn noul(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_primitive: true,
            is_struct: false,
            is_enum: false,
            is_score: false,
            fields: Vec::new(),
            variants: Vec::new(),
            score_range: None,
            json_schema: None,
        }
    }

    pub fn choice(name: impl Into<String>, variants: Vec<VariantSpec>) -> Self {
        Self {
            name: name.into(),
            is_primitive: false,
            is_struct: false,
            is_enum: true,
            is_score: false,
            fields: Vec::new(),
            variants,
            score_range: None,
            json_schema: None,
        }
    }

    pub fn score(name: impl Into<String>, min: f64, max: f64) -> Self {
        Self {
            name: name.into(),
            is_primitive: false,
            is_struct: false,
            is_enum: false,
            is_score: true,
            fields: Vec::new(),
            variants: Vec::new(),
            score_range: Some((min, max)),
            json_schema: None,
        }
    }

    pub fn text(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_primitive: true,
            is_struct: false,
            is_enum: false,
            is_score: false,
            fields: Vec::new(),
            variants: Vec::new(),
            score_range: None,
            json_schema: None,
        }
    }

    pub fn structured(
        name: impl Into<String>,
        is_enum: bool,
        json_schema: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            is_primitive: false,
            is_struct: !is_enum,
            is_enum,
            is_score: false,
            fields: Vec::new(),
            variants: Vec::new(),
            score_range: None,
            json_schema: Some(json_schema.into()),
        }
    }

    pub fn decide_kind(&self) -> DecideKind {
        if self.is_score || self.score_range.is_some() {
            DecideKind::Score
        } else if self.is_enum && !self.variants.is_empty() {
            // Special case: if enum is literally bool-like? No, bool is primitive.
            DecideKind::Choice
        } else {
            DecideKind::Noul
        }
    }

    pub fn effective_score_range(&self) -> (f64, f64) {
        self.score_range.unwrap_or((0.0, 10.0))
    }

    pub fn parsed_json_schema(&self) -> Option<serde_json::Value> {
        let raw = self.json_schema.as_deref()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        serde_json::from_str(trimmed).ok()
    }

    pub fn wants_structured_json(&self) -> bool {
        (self.is_struct || self.is_enum || self.json_schema.is_some())
            && self.parsed_json_schema().is_some()
    }

    pub fn find_variant_index(&self, key: &str) -> Option<i32> {
        // Exact match first, then case-insensitive fallback.
        if let Some(pos) = self.variants.iter().position(|v| v.name == key) {
            return Some(pos as i32);
        }
        self.variants
            .iter()
            .position(|v| v.name.eq_ignore_ascii_case(key))
            .map(|pos| pos as i32)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecisionOutput {
    pub ok: bool,
    pub choice_idx: i32,
    pub confidence: f64,
    pub expected: f64,
    pub probs: IndexMap<String, f64>,
    pub route_review: bool,
    pub model_used: String,
    pub err_msg: String,
}

impl DecisionOutput {
    pub fn err(model_used: impl Into<String>, err_msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            choice_idx: -1,
            confidence: 0.0,
            expected: 0.0,
            probs: IndexMap::new(),
            route_review: false,
            model_used: model_used.into(),
            err_msg: err_msg.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnswerOutput {
    pub ok: bool,
    pub raw_text: String,
    pub model_used: String,
    pub err_msg: String,
}

impl AnswerOutput {
    pub fn err(model_used: impl Into<String>, err_msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            raw_text: String::new(),
            model_used: model_used.into(),
            err_msg: err_msg.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DecisionQuestion {
    pub target: TypeSpec,
    pub context: String,
    pub question: String,
}
