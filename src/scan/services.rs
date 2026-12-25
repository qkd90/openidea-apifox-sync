use super::*;

fn uncomment(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let (mut quoted, mut block, mut line, mut escaped) = (None, false, false, false);
    while let Some(c) = chars.next() {
        if c == '\n' {
            line = false;
            out.push(c);
            continue;
        }
        if line {
            continue;
        }
        if block {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                block = false;
            }
            continue;
        }
        if escaped {
            escaped = false;
        } else if let Some(q) = quoted {
            if c == '\\' && q != '`' {
                escaped = true;
            } else if c == q {
                quoted = None;
            }
        } else if c == '/' && chars.peek() == Some(&'/') {
            line = true;
            continue;
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            block = true;
            out.push(' ');
            continue;
        } else if matches!(c, '"' | '\'' | '`') {
            quoted = Some(c);
        }
        out.push(c);
    }
    out
}

fn go_tag<'a>(tags: &'a str, key: &str) -> Option<&'a str> {
    let marker = format!("{key}:\"");
    let rest = tags.split_once(&marker)?.1;
    Some(rest.split_once('"')?.0)
}

fn go_schema(ty: &str, package: &str, aliases: &BTreeMap<&str, &str>) -> V {
    let ty = ty.trim_start_matches('*');
    if let Some(elem) = ty.strip_prefix("[]") {
        return json!({"type":"array","items":go_schema(elem,package,aliases)});
    }
    if let Some((_, inner)) = ty.strip_prefix("map[").and_then(|s| s.split_once(']')) {
        return json!({"type":"object","additionalProperties":go_schema(inner,package,aliases)});
    }
    let mut value = schema(ty);
    if value.get("$ref").is_some() {
        let qualified = if let Some((alias, name)) = ty.split_once('.') {
            format!("{}.{name}", aliases.get(alias).copied().unwrap_or(alias))
        } else {
            format!("{package}.{ty}")
        };
        value["$ref"] = json!(format!("#/components/schemas/{qualified}"));
    }
    value
}

pub(super) fn go(file: &str, src: &str, catalog: &mut Catalog) {
    static STRUCT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\btype\s+(\w+)\s+struct\s*\{").unwrap());
    static GROUP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(\w+)\s*:?=\s*(\w+)\.Group\(\s*"([^"]*)""#).unwrap());
    static CALL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(\w+)\.(GET|POST|PUT|DELETE|PATCH|HEAD|OPTIONS|HandleFunc|Handle)\(\s*"([^"]*)""#,
        )
        .unwrap()
    });
    static COLON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/[:*](\w+)").unwrap());
    if !src.contains("type ")
        && ![
            ".GET(",
            ".PUT(",
            ".POST(",
            ".PATCH(",
            ".DELETE(",
            ".HEAD(",
            ".OPTIONS(",
            ".Handle",
        ]
        .iter()
        .any(|s| src.contains(s))
    {
        return;
    }
    let src = uncomment(src);
    let package = src
        .lines()
        .find_map(|s| s.trim().strip_prefix("package "))
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("main");
    let mut aliases = BTreeMap::new();
    for line in src.lines() {
        let line = line.trim().trim_start_matches("import ");
        if let Some((alias, import)) = line.split_once('"') {
            let alias = alias.trim();
            if !alias.is_empty()
                && alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && let Some((path, _)) = import.split_once('"')
            {
                aliases.insert(alias, path.rsplit('/').next().unwrap_or(path));
            }
        }
    }
    static ALIAS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^\s*type\s+([A-Z]\w*)\s+(?:=\s*)?([a-z0-9]+)\s*$").unwrap()
    });
    for alias in ALIAS.captures_iter(&src) {
        let ty = schema(&alias[2]);
        if ty.get("type").is_some() {
            catalog
                .models
                .insert(format!("{package}.{}", &alias[1]), ty);
        }
    }
    for ty in STRUCT.captures_iter(&src) {
        let after = &src[ty.get(0).unwrap().end()..];
        let body = &after[..boundary(after, '}')];
        let mut props = json!({});
        let mut required = vec![];
        let mut meta = None;
        let mut embedded = Vec::new();
        let mut locations = BTreeMap::new();
        for field in body.split(['\n', ';']) {
            let (decl, tags) = field.trim().split_once('`').unwrap_or((field, ""));
            let mut words = decl.split_whitespace();
            let Some(name) = words.next() else {
                continue;
            };
            if name.ends_with(".Meta") || name == "Meta" {
                if let (Some(path), Some(method)) = (go_tag(tags, "path"), go_tag(tags, "method")) {
                    meta = Some((path, method, tags));
                }
                continue;
            }
            let Some(dt) = words.next() else {
                let item = go_schema(name, package, &aliases);
                if item.get("$ref").is_some() && go_tag(tags, "json") != Some("-") {
                    embedded.push(item);
                }
                continue;
            };
            if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
                continue;
            }
            let key = go_tag(tags, "json")
                .or_else(|| go_tag(tags, "p"))
                .unwrap_or(name)
                .split(',')
                .next()
                .unwrap_or(name);
            if key == "-" {
                continue;
            }
            let key = if key.is_empty() { name } else { key };
            let mut v = go_schema(dt, package, &aliases);
            if let Some(desc) = go_tag(tags, "dc").filter(|_| v.get("$ref").is_none()) {
                v["description"] = json!(desc);
            }
            if ["v", "validate", "binding"].iter().any(|k| {
                go_tag(tags, k)
                    .is_some_and(|x| x.split(['|', ',', '#']).any(|part| part == "required"))
            }) {
                required.push(key.to_owned());
            }
            if let Some(loc) = go_tag(tags, "in") {
                locations.insert(key, loc);
            }
            props[key] = v;
        }
        if let Some((path, methods, tags)) = meta {
            for verb in methods.split([',', '|']) {
                if !METHODS.contains(&verb.to_ascii_lowercase().as_str()) {
                    continue;
                }
                let mut r = Route::new(
                    file,
                    src[..ty.get(0).unwrap().start()].lines().count(),
                    verb,
                    path,
                    go_tag(tags, "summary").unwrap_or(&ty[1]),
                );
                if let Some(tag) = go_tag(tags, "tags") {
                    r.op["tags"] = json!([tag]);
                }
                let mut payload = json!({});
                let mut need = vec![];
                if !embedded.is_empty() && matches!(r.method.as_str(), "get" | "delete" | "head") {
                    // 等本次扫描的所有包都读完后再展开匿名查询结构。
                    r.op["x-query-embeds"] = json!(&embedded);
                }
                for (name, v) in props.as_object().unwrap() {
                    let req = required.contains(name);
                    let location = if path.contains(&format!("{{{name}}}")) {
                        "path"
                    } else if let Some(loc) = locations.get(name.as_str()) {
                        *loc
                    } else if matches!(r.method.as_str(), "get" | "delete" | "head") {
                        "query"
                    } else {
                        "body"
                    };
                    if matches!(location, "query" | "header" | "cookie" | "path") {
                        r.param(name, location, req, v.clone(), "");
                    } else {
                        payload[name] = v.clone();
                        if req {
                            need.push(name);
                        }
                    }
                }
                if !payload.as_object().unwrap().is_empty()
                    || (!embedded.is_empty() && r.op.get("x-query-embeds").is_none())
                {
                    let mut data = json!({"type":"object","properties":payload});
                    if !need.is_empty() {
                        data["required"] = json!(need);
                    }
                    if !embedded.is_empty() && r.op.get("x-query-embeds").is_none() {
                        let mut base = embedded.clone();
                        if !data["properties"].as_object().unwrap().is_empty() {
                            base.push(data);
                        }
                        data = json!({"allOf":base});
                    }
                    r.param("", "body", true, data, "");
                }
                catalog.routes.push(r);
            }
        }
        let key = format!("{package}.{}", &ty[1]);
        catalog.add_model(&key, props, required);
        if !embedded.is_empty()
            && let Some(model) = catalog.models.get_mut(&key)
        {
            embedded.push(model.take());
            *model = json!({"allOf":embedded});
        }
    }
    let mut groups = BTreeMap::<String, String>::new();
    for (i, line) in src.lines().enumerate() {
        if line.trim_start().starts_with("func ") {
            groups.clear();
        }
        for c in GROUP.captures_iter(line) {
            let prefix = groups.get(&c[2]).map_or("", String::as_str);
            groups.insert(c[1].into(), join(prefix, &c[3]));
        }
        for c in CALL.captures_iter(line) {
            let (method, path) = if c[2].starts_with("Handle") {
                let Some((m, p)) = c[3].split_once(' ') else {
                    continue;
                };
                if !METHODS.contains(&m.to_ascii_lowercase().as_str()) {
                    continue;
                }
                (m, p)
            } else {
                (&c[2], &c[3])
            };
            let path = join(groups.get(&c[1]).map_or("", String::as_str), path);
            let route = COLON.replace_all(&path, "/{$1}");
            catalog.routes.push(Route::new(file, i, method, &route, ""));
        }
    }
}

fn annotation<'a>(src: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = src.split_once(&format!("@{key}"))?;
    let Some(body) = rest.trim_start().strip_prefix('(') else {
        return Some("");
    };
    Some(&body[..boundary(body, ')')])
}
fn java_value(args: &str) -> Option<&str> {
    arg(args, "value")
        .or_else(|| arg(args, "path"))
        .or_else(|| arg(args, "name"))
        .or_else(|| parts(args).first().copied())
        .and_then(literal)
}

pub(super) fn java(file: &str, src: &str, catalog: &mut Catalog) {
    static CLASS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bclass\s+(\w+)[^{]*\{").unwrap());
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:private|public|protected)\s+(?:final\s+)?([\w.]+(?:<[^;{}()]+>)?(?:\[\])?)\s+(\w+)\s*;").unwrap()
    });
    static MAP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"@(Get|Post|Put|Patch|Delete|Request)Mapping\b").unwrap());
    static SIGNATURE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bpublic\s+(?:final\s+)?([\w.]+(?:<[^;{}()]+>)?(?:\[\])?)\s+(\w+)\s*\(")
            .unwrap()
    });
    static ANN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"@[\w.]+(?:\s*\([^()]*\))?\s*").unwrap());
    if !src.contains("class ") {
        return;
    }
    let src = uncomment(src);
    for cls in CLASS.captures_iter(&src) {
        let m = cls.get(0).unwrap();
        let after = &src[m.end()..];
        let body = &after[..boundary(after, '}')];
        let mut props = json!({});
        for f in FIELD.captures_iter(body) {
            props[&f[2]] = schema(&f[1]);
        }
        catalog.add_model(&cls[1], props, vec![]);
        let head = src[..m.start()].rsplit([';', '}']).next().unwrap_or("");
        if !head.contains("@RestController")
            && !head.contains("@Controller")
            && !head.contains("@RequestMapping")
        {
            continue;
        }
        let class_args = annotation(head, "RequestMapping").unwrap_or("");
        let base = java_value(class_args).unwrap_or("");
        if base.is_empty()
            && !class_args.is_empty()
            && !class_args.starts_with("produces")
            && !class_args.starts_with("consumes")
        {
            catalog
                .warnings
                .push(format!("{file} 类路径不是单个字面量，已跳过"));
            continue;
        }
        for mapping in MAP.captures_iter(body) {
            let marker = mapping.get(0).unwrap();
            let line = src[..m.end() + marker.start()]
                .bytes()
                .filter(|b| *b == b'\n')
                .count();
            let tail = &body[marker.start()..];
            let options = annotation(tail, &marker.as_str()[1..]).unwrap_or("");
            let verb = if &mapping[1] == "Request" {
                arg(options, "method")
                    .and_then(|s| s.strip_prefix("RequestMethod."))
                    .unwrap_or("")
            } else {
                &mapping[1]
            };
            if !METHODS.contains(&verb.to_ascii_lowercase().as_str()) {
                catalog
                    .warnings
                    .push(format!("{file}:{} 缺少唯一的 HTTP 方法，已跳过", line + 1));
                continue;
            }
            let value = java_value(options);
            if value.is_none()
                && (arg(options, "path").is_some()
                    || arg(options, "value").is_some()
                    || (!options.is_empty() && !options.contains('=')))
            {
                catalog.warnings.push(format!(
                    "{file}:{} 方法路径不是单个字面量，已跳过",
                    line + 1
                ));
                continue;
            }
            let Some(sig) = SIGNATURE.captures(tail) else {
                continue;
            };
            let before = &tail[..sig.get(0).unwrap().start()];
            if MAP.find_iter(before).count() > 1 {
                continue;
            }
            let rest = &tail[sig.get(0).unwrap().end()..];
            let end = boundary(rest, ')');
            if end == rest.len() {
                continue;
            }
            let previous = body[..marker.start()]
                .rsplit([';', '}'])
                .next()
                .unwrap_or("");
            let annotations = format!("{previous}{before}");
            let summary = annotation(&annotations, "Operation")
                .and_then(|s| arg(s, "summary"))
                .and_then(literal)
                .or_else(|| annotation(&annotations, "ApiOperation").and_then(java_value))
                .unwrap_or(&sig[2]);
            let path = join(base, value.unwrap_or(""));
            let mut r = Route::new(file, line, verb, &path, summary);
            let result = sig[1].trim();
            // 自定义泛型包装器的字段依赖实例化类型，不能把里层类型当作完整响应。
            if !result.contains('<')
                || ["List<", "Map<", "ResponseEntity<", "Set<"]
                    .iter()
                    .any(|t| result.starts_with(t))
            {
                r.response("200", result);
            } else {
                catalog
                    .notes
                    .push(format!("{file}:{} 未展开自定义泛型响应 {result}", line + 1));
            }
            for p in parts(&rest[..end]) {
                let cleaned = ANN.replace_all(p, "");
                let cleaned = cleaned.trim().trim_start_matches("final ");
                let Some((ty, name)) = cleaned.rsplit_once(char::is_whitespace) else {
                    continue;
                };
                if matches!(
                    ty.trim(),
                    "HttpServletRequest"
                        | "HttpServletResponse"
                        | "BindingResult"
                        | "Principal"
                        | "HttpSession"
                ) {
                    continue;
                }
                let (attr, loc) = [
                    ("PathVariable", "path"),
                    ("RequestHeader", "header"),
                    ("RequestBody", "body"),
                    ("CookieValue", "cookie"),
                    ("RequestParam", "query"),
                ]
                .into_iter()
                .find(|(key, _)| p.contains(&format!("@{key}")))
                .unwrap_or(("RequestParam", "query"));
                let opts = annotation(p, attr).unwrap_or("");
                let key = java_value(opts).unwrap_or(name);
                let required = arg(opts, "required") != Some("false")
                    && arg(opts, "defaultValue").is_none()
                    && !ty.starts_with("Optional<");
                r.param(key, loc, required, schema(ty), "");
            }
            catalog.routes.push(r);
        }
    }
}
