use super::*;

// 保留起始行和缩进，合并跨行的装饰器、函数签名及 Field(...)。
fn statements(src: &str) -> Vec<(usize, usize, String)> {
    let mut out = vec![];
    let mut pending = String::new();
    let (mut start, mut indent, mut depth) = (0, 0, 0usize);
    let mut doc = None;
    for (i, line) in src.lines().enumerate() {
        let mut text = line.trim();
        if let Some(delim) = doc {
            let Some((_, rest)) = text.split_once(delim) else {
                continue;
            };
            doc = None;
            text = rest.trim();
        }
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        // 跳过多行字符串（含函数调用内的 SQL 和 f-string），保留结束引号后的右括号。
        for delim in ["\"\"\"", "'''"] {
            if let Some((left, rest)) = text.split_once(delim) {
                if !rest.contains(delim) {
                    doc = Some(delim);
                    text = left;
                } else if left.is_empty() {
                    text = "";
                }
                break;
            }
        }
        if text.is_empty() {
            continue;
        }
        if pending.is_empty() {
            start = i;
            indent = line.len() - line.trim_start().len();
        }
        let mut quoted = None;
        let mut escaped = false;
        for c in text.chars() {
            if escaped {
                escaped = false;
            } else if let Some(q) = quoted {
                if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quoted = None;
                }
            } else if c == '#' {
                break;
            } else if matches!(c, '\'' | '"') {
                quoted = Some(c);
            } else if matches!(c, '(' | '[' | '{') {
                depth += 1;
            } else if matches!(c, ')' | ']' | '}') {
                depth = depth.saturating_sub(1);
            }
            pending.push(c);
        }
        if depth == 0 {
            out.push((start, indent, std::mem::take(&mut pending)));
        } else {
            pending.push(' ');
        }
    }
    out
}

fn field(raw: &str) -> Option<(String, String, V, bool, String, String)> {
    let i = boundary(raw, '=');
    let (left, default) = if i == raw.len() {
        (raw, "")
    } else {
        (&raw[..i], &raw[i + 1..])
    };
    let (name, ty) = left.split_once(':').unwrap_or((left, "str"));
    let (name, ty, default) = (name.trim(), ty.trim(), default.trim());
    if name.starts_with(['_', '*'])
        || name.is_empty()
        || matches!(name, "self" | "cls")
        || name.contains(' ')
        || matches!(ty, "Request" | "Response" | "BackgroundTasks" | "WebSocket")
        || default.starts_with("Depends(")
        || default.starts_with("Security(")
    {
        return None;
    }
    let (kind, opts) = default
        .split_once('(')
        .map_or(("", ""), |(k, o)| (k, o.strip_suffix(')').unwrap_or(o)));
    let key = arg(opts, "alias").and_then(literal).unwrap_or(name);
    let mut value = schema(ty);
    let description = arg(opts, "description").and_then(literal).unwrap_or("");
    let required = if kind.is_empty() {
        default.is_empty() || default == "..."
    } else {
        let initial = arg(opts, "default")
            .or_else(|| parts(opts).first().copied().filter(|p| !p.contains('=')));
        initial.is_none_or(|d| d == "...") && arg(opts, "default_factory").is_none()
    };
    if !description.is_empty() && !value.is_null() && value.get("$ref").is_none() {
        value["description"] = json!(description);
    }
    for (origin, to) in [
        ("min_length", "minLength"),
        ("max_length", "maxLength"),
        ("ge", "minimum"),
        ("le", "maximum"),
        ("gt", "minimum"),
        ("lt", "maximum"),
    ] {
        if let Some(v) = arg(opts, origin).and_then(|s| s.parse::<serde_json::Number>().ok()) {
            let k = if value["type"] == "array" {
                to.replace("Length", "Items")
            } else {
                to.to_owned()
            };
            value[k] = V::Number(v);
            if matches!(origin, "lt" | "gt") {
                value[if origin == "lt" {
                    "exclusiveMaximum"
                } else {
                    "exclusiveMinimum"
                }] = json!(true);
            }
        }
    }
    if let Some(pattern) = arg(opts, "pattern").and_then(literal) {
        value["pattern"] = json!(pattern);
    }
    Some((
        key.to_owned(),
        ty.to_owned(),
        value,
        required,
        kind.to_owned(),
        description.to_owned(),
    ))
}

type Node = (String, String);
type Parents = BTreeMap<Node, Vec<(Node, String)>>;

fn mounts(
    node: &Node,
    links: &Parents,
    prefixes: &BTreeMap<Node, String>,
    depth: usize,
) -> Result<Vec<String>, String> {
    if depth >= 16 {
        return Err("路由挂载形成循环或嵌套过深".into());
    }
    let suffix = prefixes.get(node).map_or("", String::as_str);
    let Some(parents) = links.get(node) else {
        return Ok(vec![suffix.to_owned()]);
    };
    let mut out = vec![];
    for (parent, prefix) in parents {
        for p in mounts(parent, links, prefixes, depth + 1)? {
            out.push(format!("{p}{prefix}{suffix}"));
            if out.len() > 128 {
                return Err("路由挂载组合过多".into());
            }
        }
    }
    Ok(out)
}

pub(super) fn collect(files: &Files, catalog: &mut Catalog) {
    static MODEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^class\s+(\w+)\s*\([^)]*\bBaseModel\b").unwrap());
    static VIEW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^@(\w+)\.(get|put|post|delete|patch|head|options|trace|route|api_route)\s*\((.*)\)\s*$").unwrap()
    });
    static FUNC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:async\s+)?def\s+(\w+)\s*\(").unwrap());
    static ROUTER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\w+)\s*=\s*(?:\w+\.)?(?:FastAPI|APIRouter|Flask|Blueprint)\s*\((.*)\)")
            .unwrap()
    });
    static INCLUDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\w+)\.(?:include_router|register_blueprint)\s*\((.*)\)").unwrap()
    });
    let mut prefixes = BTreeMap::new();
    let mut links = Parents::new();
    let mut pending = vec![];
    for (file, src) in files {
        if !file.ends_with(".py")
            || ![
                "BaseModel",
                "FastAPI",
                "APIRouter",
                "Flask",
                "Blueprint",
                "include_router",
                "@app.",
                "@router.",
            ]
            .iter()
            .any(|s| src.contains(s))
        {
            continue;
        }
        let lines = statements(src);
        let mut imports = BTreeMap::new();
        for (i, (line, indent, text)) in lines.iter().enumerate() {
            let text = text.trim();
            if let Some((module, name)) = text
                .strip_prefix("from ")
                .and_then(|s| s.split_once(" import "))
            {
                for sym in parts(name.trim_matches(['(', ')'])) {
                    let (original, alias) = sym.split_once(" as ").unwrap_or((sym, sym));
                    imports.insert(alias, (module, original));
                }
            } else if let Some(c) = MODEL.captures(text) {
                let mut fields = json!({});
                let mut req = vec![];
                let mut level = None;
                for (_, nested, s) in &lines[i + 1..] {
                    if nested <= indent {
                        break;
                    }
                    if *nested != *level.get_or_insert(*nested)
                        || !s.contains(':')
                        || ["def ", "class ", "@", "#"]
                            .iter()
                            .any(|p| s.starts_with(p))
                    {
                        continue;
                    }
                    if let Some((name, _, v, required, _, _)) = field(s) {
                        fields[&name] = v;
                        if required {
                            req.push(name);
                        }
                    }
                }
                catalog.add_model(&c[1], fields, req);
            } else if let Some(c) = ROUTER.captures(text) {
                let prefix = arg(&c[2], "prefix").or_else(|| arg(&c[2], "url_prefix"));
                if prefix.is_some() && prefix.and_then(literal).is_none() {
                    catalog
                        .warnings
                        .push(format!("{file}:{} 路由前缀不是字面量", line + 1));
                }
                prefixes.insert(
                    (file.clone(), c[1].into()),
                    prefix.and_then(literal).unwrap_or("").to_owned(),
                );
            } else if let Some(c) = INCLUDE.captures(text) {
                let args = &c[2];
                let Some(target) = parts(args).first().copied() else {
                    continue;
                };
                let target = target.strip_prefix("router=").unwrap_or(target);
                let mut child = (file.clone(), target.to_owned());
                let (alias, attr) = target.split_once('.').unwrap_or((target, ""));
                if let Some(&(module, original)) = imports.get(alias) {
                    let mut name = module.replace('.', "/");
                    child.1 = original.into();
                    if !attr.is_empty() {
                        name = format!("{name}/{original}");
                        child.1 = attr.into();
                    }
                    // 项目的 Python 包别名可能与磁盘根目录不同，只接受唯一的最长后缀。
                    let mut suffix = name.trim_matches('/');
                    loop {
                        let candidates: Vec<_> = files
                            .keys()
                            .filter(|f| {
                                let stem = f.strip_suffix(".py").unwrap_or("");
                                stem == suffix || stem.ends_with(&format!("/{suffix}"))
                            })
                            .collect();
                        if candidates.len() == 1 {
                            child.0 = candidates[0].clone();
                            break;
                        }
                        let Some((_, tail)) = suffix.split_once('/') else {
                            catalog
                                .warnings
                                .push(format!("{file}:{} 无法定位路由 {target} 的来源", line + 1));
                            break;
                        };
                        suffix = tail;
                    }
                }
                let raw = arg(args, "prefix")
                    .or_else(|| arg(args, "url_prefix"))
                    .unwrap_or("\"\"");
                if let Some(prefix) = literal(raw) {
                    let parents = links.entry(child).or_default();
                    if arg(args, "include_in_schema") != Some("False") {
                        parents.push(((file.clone(), c[1].to_string()), prefix.to_owned()));
                    }
                } else {
                    catalog
                        .warnings
                        .push(format!("{file}:{} 挂载前缀不是字面量", line + 1));
                }
            } else if let Some(c) = VIEW.captures(text) {
                let args = &c[3];
                if arg(args, "include_in_schema") == Some("False") {
                    continue;
                }
                let Some(path) = arg(args, "path")
                    .or_else(|| parts(args).first().copied())
                    .and_then(literal)
                else {
                    catalog
                        .warnings
                        .push(format!("{file}:{} 跳过动态路径", line + 1));
                    continue;
                };
                let Some((_, _, signature)) =
                    lines[i + 1..].iter().find(|(_, _, s)| !s.starts_with('@'))
                else {
                    continue;
                };
                let Some(func) = FUNC.captures(signature) else {
                    continue;
                };
                let rest = &signature[func.get(0).unwrap().end()..];
                let close = boundary(rest, ')');
                if close == rest.len() {
                    continue;
                }
                let result = arg(args, "response_model")
                    .or_else(|| rest[close + 1..].trim().strip_prefix("->"))
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches(':');
                let status = arg(args, "status_code")
                    .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
                    .unwrap_or("200");
                let summary = arg(args, "summary").and_then(literal).unwrap_or(&func[1]);
                let verbs = if matches!(&c[2], "route" | "api_route") {
                    parts(
                        arg(args, "methods")
                            .unwrap_or("['GET']")
                            .trim_matches(['[', ']']),
                    )
                    .into_iter()
                    .filter_map(literal)
                    .collect()
                } else {
                    vec![&c[2]]
                };
                for verb in verbs {
                    if !METHODS.contains(&verb.to_ascii_lowercase().as_str()) {
                        continue;
                    }
                    let mut r = Route::new(file, *line, verb, path, summary);
                    r.response(status, result);
                    if let Some(desc) = arg(args, "description").and_then(literal) {
                        r.op["description"] = json!(desc);
                    }
                    for item in parts(&rest[..close]) {
                        let Some((name, ty, v, required, kind, desc)) = field(item) else {
                            continue;
                        };
                        let loc = if r.path.contains(&format!("{{{name}}}")) || kind == "Path" {
                            "path"
                        } else if kind == "Header" {
                            "header"
                        } else if kind == "Cookie" {
                            "cookie"
                        } else if kind == "Body"
                            || (kind != "Query"
                                && (v.get("$ref").is_some()
                                    || v.get("allOf").is_some()
                                    || matches!(v["type"].as_str(), Some("array" | "object")))
                                && !ty.starts_with("Literal["))
                        {
                            "body"
                        } else {
                            "query"
                        };
                        let name = if loc == "header" {
                            name.replace('_', "-")
                        } else {
                            name
                        };
                        r.param(&name, loc, required, v, &desc);
                    }
                    pending.push(((file.clone(), c[1].to_owned()), r));
                }
            }
        }
    }
    for (node, r) in pending {
        match mounts(&node, &links, &prefixes, 0) {
            Ok(bases) => {
                for base in bases {
                    let mut item = r.clone();
                    item.path = join(&base, &item.path);
                    catalog.routes.push(item);
                }
            }
            Err(e) => catalog.warnings.push(e),
        }
    }
}
