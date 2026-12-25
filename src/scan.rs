//! 静态扫描只收集路由及其依赖的结构。源文件位置仅供本机定位。
use regex_lite::Regex;
use serde_json::{Value as V, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

mod python;
mod services;

pub type Files = BTreeMap<String, String>;
pub const METHODS: [&str; 8] = [
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

#[derive(Debug, Default)]
pub struct Catalog {
    pub routes: Vec<Route>,
    models: BTreeMap<String, V>,
    ambiguous: BTreeSet<String>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Route {
    pub file: String,
    pub line: usize,
    pub method: String,
    pub path: String,
    pub op: V,
}

impl Route {
    pub fn key(&self) -> String {
        format!("{} {}", self.method.to_ascii_uppercase(), self.path)
    }

    fn new(file: &str, line: usize, method: &str, path: &str, title: &str) -> Self {
        let group = file
            .rsplit('/')
            .next()
            .unwrap_or(file)
            .rsplit_once('.')
            .map_or(file, |v| v.0);
        let title = if title.is_empty() { path } else { title };
        let mut r = Self {
            file: file.to_owned(),
            line,
            method: method.to_ascii_lowercase(),
            path: path.to_owned(),
            op: json!({"summary": title, "tags":[group], "parameters":[], "responses":{"200":{"description":"OK"}}}),
        };
        static PATH_PARAM: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\{([^}:]+)(?::[^}]+)?\}").unwrap());
        r.path = PATH_PARAM.replace_all(path, "{$1}").into_owned();
        for m in PATH_PARAM.captures_iter(path) {
            r.param(&m[1], "path", true, json!({"type":"string"}), "");
        }
        r
    }

    fn param(&mut self, name: &str, location: &str, required: bool, schema: V, description: &str) {
        if location == "body" {
            self.op["requestBody"] =
                json!({"required":required,"content":{"application/json":{"schema":schema}}});
            return;
        }
        let params = self.op["parameters"].as_array_mut().unwrap();
        let mut v = json!({"name":name,"in":location,"required":required || location=="path","schema":schema});
        if !description.is_empty() {
            v["description"] = json!(description);
        }
        if let Some(existing) = params
            .iter_mut()
            .find(|p| p["name"] == name && p["in"] == location)
        {
            *existing = v;
        } else {
            params.push(v);
        }
    }

    fn response(&mut self, code: &str, ty: &str) {
        let mut v = json!({"description":"Success"});
        if !matches!(ty, "" | "void" | "None" | "Void" | "Response") && code != "204" {
            v["content"] = json!({"application/json":{"schema":schema(ty)}});
        }
        self.op["responses"] = json!({code:v});
    }
}

impl Catalog {
    fn add_model(&mut self, name: &str, fields: V, required: Vec<String>) {
        let mut model = json!({"type":"object","properties":fields});
        if !required.is_empty() {
            model["required"] = json!(required);
        }
        if self.models.get(name).is_some_and(|m| m != &model) {
            self.ambiguous.insert(name.to_owned());
        }
        self.models.insert(name.to_owned(), model);
    }

    /// 单接口及增量同步只带所选接口能到达的模型，包括嵌套和循环引用。
    pub fn document(&self, routes: &[&Route]) -> Result<V, String> {
        if routes.is_empty() {
            return Err("未找到接口，请检查扫描目录和已保存的路由声明".into());
        }
        let mut doc = json!({"openapi":"3.0.3","info":{"title":"OpenIDEA API","version":"1.0.0"},"paths":{}, "components":{"schemas":{}}});
        let mut todo = Vec::new();
        for r in routes {
            if !doc["paths"][&r.path][&r.method].is_null() {
                return Err(format!("{} 重复，请缩小扫描范围或选择单个来源", r.key()));
            }
            doc["paths"][&r.path][&r.method] = r.op.clone();
            todo.push(&r.op);
        }
        let mut seen = BTreeSet::new();
        while let Some(v) = todo.pop() {
            if let Some(name) = v
                .get("$ref")
                .and_then(V::as_str)
                .and_then(|s| s.strip_prefix("#/components/schemas/"))
            {
                if !seen.insert(name) {
                    continue;
                }
                if self.ambiguous.contains(name) {
                    return Err(format!("模型 {name} 存在多个不同定义，请缩小扫描目录"));
                }
                let model = self.models.get(name).ok_or_else(|| {
                    format!(
                        "未能解析模型 {name}，请把模型文件加入扫描目录，或改用生成的 OpenAPI JSON"
                    )
                })?;
                doc["components"]["schemas"][name] = model.clone();
                todo.push(model);
            } else if let Some(a) = v.as_array() {
                todo.extend(a);
            } else if let Some(o) = v.as_object() {
                todo.extend(o.values());
            }
        }
        Ok(doc)
    }
}

pub fn scan(files: &Files, prefix: &str) -> Catalog {
    let mut catalog = Catalog::default();
    python::collect(files, &mut catalog);
    for (path, source) in files {
        if path.ends_with(".go") {
            services::go(path, source, &mut catalog);
        }
        if path.ends_with(".java") {
            services::java(path, source, &mut catalog);
        }
    }
    for r in &mut catalog.routes {
        if let Some(embeds) = r.op.as_object_mut().unwrap().remove("x-query-embeds") {
            let mut seen = BTreeSet::new();
            let mut todo = vec![&embeds];
            while let Some(item) = todo.pop() {
                if let Some(name) = item
                    .get("$ref")
                    .and_then(V::as_str)
                    .and_then(|s| s.strip_prefix("#/components/schemas/"))
                {
                    if !seen.insert(name) {
                        continue;
                    }
                    if let Some(model) = catalog
                        .models
                        .get(name)
                        .filter(|_| !catalog.ambiguous.contains(name))
                    {
                        todo.push(model);
                    } else {
                        catalog
                            .warnings
                            .push(format!("{} 未能展开嵌入查询模型 {name}", r.key()));
                    }
                } else if let Some(arr) = item.as_array().or_else(|| item["allOf"].as_array()) {
                    todo.extend(arr);
                } else if let Some(fields) = item["properties"].as_object() {
                    for (key, s) in fields {
                        let required = item["required"]
                            .as_array()
                            .is_some_and(|req| req.iter().any(|t| t == key));
                        r.param(key, "query", required, s.clone(), "");
                    }
                }
            }
        }
        r.path = join(prefix, &r.path);
        // 挂载前缀本身也可能有路径参数。
        for fragment in r.path.clone().split('/') {
            if let Some(name) = fragment.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
                && !r.op["parameters"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["in"] == "path" && p["name"] == name)
            {
                if let Some(p) = r.op["parameters"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|p| p["name"] == name && p["in"] == "query")
                {
                    p["in"] = json!("path");
                    p["required"] = json!(true);
                } else {
                    r.param(name, "path", true, json!({"type":"string"}), "");
                }
            }
        }
    }
    catalog.routes.sort_by(|a, b| {
        (&a.path, &a.method, &a.file, a.line).cmp(&(&b.path, &b.method, &b.file, b.line))
    });
    catalog
}

pub fn supported(path: &str) -> bool {
    !path.split('/').any(|p| {
        matches!(
            p,
            "vendor"
                | "node_modules"
                | "target"
                | "build"
                | "dist"
                | ".venv"
                | "venv"
                | "__pycache__"
                | ".git"
                | "tests"
                | "test"
                | "outputs"
                | ".idea"
                | ".openidea"
        )
    }) && !path.ends_with("_test.go")
        && !path.ends_with("Test.java")
        && !path.rsplit('/').next().unwrap_or("").starts_with("test_")
        && [".py", ".go", ".java"]
            .iter()
            .any(|ext| path.ends_with(ext))
}

fn join(base: &str, part: &str) -> String {
    if part.is_empty() && !base.is_empty() {
        return base.to_owned();
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        part.trim_start_matches('/')
    )
}

// 逗号、方括号或括号可能出现在字符串、类型参数和嵌套表达式中。
fn boundary(text: &str, end: char) -> usize {
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if c == '\\' && q != '`' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if c == end && depth == 0 {
            return i;
        } else if matches!(c, '\'' | '"' | '`') {
            quote = Some(c);
        } else if matches!(c, '(' | '[' | '{' | '<') {
            depth += 1;
        } else if matches!(c, ')' | ']' | '}' | '>') {
            depth = depth.saturating_sub(1);
        }
    }
    text.len()
}

fn parts(mut text: &str) -> Vec<&str> {
    let mut out = vec![];
    while !text.is_empty() {
        let n = boundary(text, ',');
        let item = text[..n].trim();
        if !item.is_empty() {
            out.push(item);
        }
        if n == text.len() {
            break;
        }
        text = &text[n + 1..];
    }
    out
}

fn literal(text: &str) -> Option<&str> {
    let t = text.trim();
    let t = t.strip_prefix('r').unwrap_or(t);
    let q = t.chars().next()?;
    if !matches!(q, '\'' | '"' | '`') || !t.ends_with(q) || t.len() < 2 {
        return None;
    }
    let s = &t[1..t.len() - 1];
    if s.contains(q) { None } else { Some(s) }
}
fn arg<'a>(args: &'a str, key: &str) -> Option<&'a str> {
    parts(args)
        .into_iter()
        .filter_map(|s| s.split_once('='))
        .find_map(|(k, v)| (k.trim() == key).then(|| v.trim()))
}

fn schema(raw: &str) -> V {
    let t = raw.trim().trim_start_matches('*').trim_matches(['\'', '"']);
    if t.len() > 1024 {
        return json!({});
    }
    if let Some(inner) = t
        .strip_suffix(" | None")
        .or_else(|| t.strip_prefix("None | "))
        .or_else(|| {
            t.strip_prefix("Optional[")
                .and_then(|s| s.strip_suffix(']'))
        })
    {
        let mut v = schema(inner);
        if v.get("$ref").is_some() {
            v = json!({"allOf":[v]});
        }
        v["nullable"] = json!(true);
        return v;
    }
    if let Some(elem) = t.strip_prefix("[]").or_else(|| t.strip_suffix("[]")) {
        return json!({"type":"array","items":schema(elem)});
    }
    if let Some((outer, tail)) = t.split_once(['[', '<']) {
        let inner = tail.trim_end().strip_suffix([']', '>']).unwrap_or(tail);
        let args = parts(inner);
        let elem = args.first().copied().unwrap_or("");
        return match outer.trim() {
            "List" | "list" | "Set" | "set" | "Collection" | "ArrayList" | "Iterable"
            | "Sequence" | "tuple" => json!({"type":"array","items":schema(elem)}),
            "Dict" | "dict" | "Map" | "HashMap" => {
                json!({"type":"object","additionalProperties":schema(args.get(1).copied().unwrap_or(""))})
            }
            "ResponseEntity" | "Mono" | "Optional" | "Annotated" => schema(elem),
            "Literal" => {
                let items: Vec<V> = args
                    .iter()
                    .filter_map(|s| {
                        literal(s)
                            .map(|x| json!(x))
                            .or_else(|| s.parse::<i64>().ok().map(V::from))
                    })
                    .collect();
                if items.is_empty() {
                    json!({})
                } else {
                    json!({"type":if items[0].is_number(){"integer"}else{"string"},"enum":items})
                }
            }
            _ => schema(outer),
        };
    }
    let name = t.rsplit('.').next().unwrap_or(t);
    match name {
        "int" | "int32" | "Integer" | "Short" | "short" | "uint" | "uint32" | "byte" => {
            json!({"type":"integer","format":"int32"})
        }
        "int64" | "uint64" | "long" | "Long" | "BigInteger" => {
            json!({"type":"integer","format":"int64"})
        }
        "float" | "float32" | "float64" | "Float" | "FiniteFloat" | "double" | "Double"
        | "Decimal" | "BigDecimal" => json!({"type":"number"}),
        "boolean" | "bool" | "Boolean" => json!({"type":"boolean"}),
        "str" | "String" | "string" | "char" | "Character" => json!({"type":"string"}),
        "LocalDate" | "date" => json!({"type":"string","format":"date"}),
        "Time" | "LocalDateTime" | "datetime" | "Date" | "Instant" => {
            json!({"type":"string","format":"date-time"})
        }
        "UUID" => json!({"type":"string","format":"uuid"}),
        "Map" | "dict" | "Dict" | "Object" | "object" | "JSONObject" => json!({"type":"object"}),
        "Any" | "Void" | "None" | "Response" | "JSONResponse" | "ResponseEntity" => json!({}),
        _ if name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            json!({"$ref":format!("#/components/schemas/{name}")})
        }
        _ => json!({}),
    }
}
