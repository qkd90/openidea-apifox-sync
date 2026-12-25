//! OpenIDEA 主机负责文件访问、密钥及 HTTPS。扫描器可独立离线运行。
mod apifox;
pub mod scan;

use apifox::Target;
use openidea_plugin::views::{Body, Button, TreeItem, View, ViewEvent, Viewport, Views};
use openidea_plugin::{
    ContentTab, Error, Event, Invocation, NotificationLevel as Level, PickItem, Plugin, Project,
    host, register_plugin,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const TITLE: &str = "Apifox Sync";
const VIEW: &str = "routes";
const LIMIT: u32 = 2500;
const MAX_BYTES: usize = 24 * 1024 * 1024;

#[derive(Default)]
pub struct ApifoxSync;
register_plugin!(ApifoxSync, views);

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    scope: String,
    prefix: String,
    target: Target,
    auto: bool,
    approved_notes: String,
    synced: BTreeMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    entries: Vec<(String, String, String, usize)>,
    warnings: Vec<String>,
}

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn local(root: &str, path: &str) -> Option<String> {
    let s = path.replace('\\', "/");
    let base = root.trim_end_matches('/');
    if s == base {
        return Some(String::new());
    }
    let rel = if s.starts_with('/') || s.contains(':') {
        s.strip_prefix(base)?.strip_prefix('/')?
    } else {
        &s
    };
    if rel.split('/').any(|s| s == ".." || s == ".") {
        return None;
    }
    Some(rel.to_string())
}

fn within(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

impl Settings {
    fn get(key: &str) -> Result<Self, Error> {
        match host::storage::get(key)? {
            Some(s) => serde_json::from_str(&s).map_err(|_| "插件配置损坏，未执行同步".into()),
            None => Ok(Self::default()),
        }
    }
    fn save(&self, key: &str) -> Result<(), Error> {
        host::storage::set(
            key,
            &serde_json::to_string(self).map_err(|e| e.to_string())?,
        )?;
        host::refresh_view(VIEW);
        Ok(())
    }
    fn scan(&self, project: &Project, root: &str, key: &str) -> Result<scan::Catalog, Error> {
        let task = host::begin_task("扫描接口声明", true);
        let mut files = scan::Files::new();
        let mut total = 0;
        let base = if self.scope.is_empty() {
            String::new()
        } else {
            format!("{}/", self.scope)
        };
        for ext in ["py", "go", "java"] {
            let paths = project.find_files(&format!("{base}**/*.{ext}"), LIMIT)?;
            if paths.len() >= LIMIT as usize {
                return Err(format!("{ext} 文件达到扫描上限 {LIMIT}，请缩小扫描目录").into());
            }
            for path in paths {
                let Some(rel) = local(root, &path) else {
                    continue;
                };
                if !within(&rel, &self.scope) || !scan::supported(&rel) {
                    continue;
                }
                if files.len().is_multiple_of(32) {
                    if task.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    task.report(files.len() as u32, None, Some(&rel));
                }
                // read_bytes 读取磁盘版本，避免其他编辑器未保存的草稿被自动上传。
                let data = project.read_bytes(&path)?;
                total += data.len();
                if total > MAX_BYTES {
                    return Err("源码超过 24 MiB，请按服务设置扫描目录".into());
                }
                let source =
                    String::from_utf8(data).map_err(|_| format!("{rel} 不是 UTF-8 源码"))?;
                files.insert(rel, source);
            }
        }
        if task.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let catalog = scan::scan(&files, &self.prefix);
        let index = Index {
            entries: catalog
                .routes
                .iter()
                .map(|r| {
                    (
                        r.key(),
                        r.op["summary"].as_str().unwrap_or_default().into(),
                        r.file.clone(),
                        r.line,
                    )
                })
                .collect(),
            warnings: catalog
                .warnings
                .iter()
                .chain(&catalog.notes)
                .cloned()
                .collect(),
        };
        host::storage::set(
            &format!("{key}.index"),
            &serde_json::to_string(&index).map_err(|e| e.to_string())?,
        )?;
        host::refresh_view(VIEW);
        Ok(catalog)
    }
}

fn selected(ctx: &Invocation, root: &str) -> Result<String, Error> {
    let paths = ctx.selected_paths();
    if paths.len() > 1 {
        return Err("请选择一个文件或目录，跨文件上传可用「选择接口上传」".into());
    }
    let path = paths
        .first()
        .cloned()
        .or_else(|| ctx.editor().map(|e| e.path()))
        .ok_or("请选择文件或打开编辑器")?;
    local(root, &path).ok_or_else(|| "请在当前项目内选择文件".into())
}

impl ApifoxSync {
    fn execute(&mut self, id: &str, ctx: &Invocation) -> Result<(), Error> {
        if id == "permissions" {
            return host::open_permissions();
        }
        if id == "open" {
            return host::reveal_view(VIEW);
        }
        let project = ctx.project().ok_or("请先打开一个项目")?;
        let root = project.root()?.replace('\\', "/");
        let key = digest(&root);
        let mut settings = Settings::get(&key)?;
        match id {
            "configure" | "scope" => {
                if id == "configure" {
                    settings.target = settings.target.configure()?;
                } else {
                    let mut proposed = settings.scope.clone();
                    if !ctx.selected_paths().is_empty() {
                        proposed = selected(ctx, &root)?;
                        if scan::supported(&proposed) {
                            proposed = proposed.rsplit_once('/').map_or("", |p| p.0).to_owned();
                        }
                    }
                    let path = host::input(
                        "扫描目录，填写项目相对路径，留空扫描整个项目",
                        Some(&proposed),
                    )?
                    .ok_or(Error::Cancelled)?
                    .trim()
                    .replace('\\', "/");
                    let path = path.trim_end_matches('/');
                    if path.starts_with('/')
                        || path.contains([':', '*', '?', '[', ']', '{', '}'])
                        || path.split('/').any(|s| s == ".." || s == ".")
                    {
                        return Err("请填写项目内的相对目录，不支持通配符".into());
                    }
                    let prefix = host::input(
                        "附加 URL 前缀，如 /api/v1，留空沿用源码",
                        Some(&settings.prefix),
                    )?
                    .ok_or(Error::Cancelled)?;
                    let prefix = prefix.trim().trim_end_matches('/');
                    if !prefix.is_empty()
                        && (!prefix.starts_with('/')
                            || prefix.contains(['?', '#', '{', '}', ':', '\\'])
                            || prefix.chars().any(char::is_whitespace))
                    {
                        return Err("路径前缀应为 / 开头的固定路径".into());
                    }
                    settings.scope = path.into();
                    settings.prefix = prefix.into();
                }
                host::cancel_schedule(&key);
                settings.auto = false;
                settings.synced.clear();
                host::storage::delete(&format!("{key}.index"))?;
                settings.save(&key)?;
                host::notify(
                    Level::Info,
                    TITLE,
                    "配置已保存，自动同步已关闭。请重新扫描并核对接口。",
                );
                return Ok(());
            }
            "auto" if settings.auto => {
                settings.auto = false;
                host::cancel_schedule(&key);
                settings.save(&key)?;
                host::notify(Level::Info, TITLE, "已关闭当前项目的保存时同步");
                return Ok(());
            }
            "timer" if !settings.auto => return Ok(()),
            "spec" => {
                let path = selected(ctx, &root)?;
                if !path.ends_with(".json") {
                    return Err("请选择已生成的 OpenAPI 或 Swagger JSON 文件".into());
                }
                let raw = project.read_bytes(&path)?;
                let spec: Value =
                    serde_json::from_slice(&raw).map_err(|_| "文件不是有效的 JSON")?;
                if !spec["openapi"]
                    .as_str()
                    .is_some_and(|v| v.starts_with("3."))
                    && spec["swagger"] != "2.0"
                {
                    return Err("仅支持 OpenAPI 3.x 或 Swagger 2.0".into());
                }
                let count = spec["paths"]
                    .as_object()
                    .ok_or("缺少 paths")?
                    .values()
                    .map(|p| scan::METHODS.iter().filter(|m| p[**m].is_object()).count())
                    .sum::<usize>();
                if count == 0 {
                    return Err("文件中没有可导入的 HTTP 接口".into());
                }
                if settings.target.project == 0 {
                    return Err("请先配置 Apifox 项目".into());
                }
                if host::confirm(
                    "上传完整 OpenAPI 文件？",
                    &format!(
                        "{}\n{path} · {count} 个接口\n将发送整个 JSON，包括示例和服务器地址。请先核对敏感信息。合并已有记录，不删除其他资源。",
                        settings.target.label()
                    ),
                )? {
                    let _task = host::begin_task("导入 OpenAPI", false);
                    host::notify(Level::Info, TITLE, &settings.target.upload(&spec, count)?);
                }
                return Ok(());
            }
            "scan" | "preview" | "current" | "select" | "sync" | "auto" | "timer" => {}
            _ => return Err(Error::NotFound(id.into())),
        }
        let catalog = settings.scan(&project, &root, &key)?;
        let warnings: Vec<_> = catalog.warnings.iter().chain(&catalog.notes).collect();
        if id == "scan" {
            host::reveal_view(VIEW)?;
            host::notify(
                Level::Info,
                TITLE,
                &format!(
                    "共 {} 个接口，{} 条提示",
                    catalog.routes.len(),
                    warnings.len()
                ),
            );
            return Ok(());
        }
        let mut selected_routes: Vec<_> = catalog.routes.iter().collect();
        if id == "current" {
            let path = selected(ctx, &root)?;
            selected_routes.retain(|r| within(&r.file, &path));
        }
        if selected_routes.is_empty() {
            return Err("所选范围没有可同步的接口，请检查扫描目录并保存文件".into());
        }
        if id == "select" {
            if selected_routes.len() > 5000 {
                return Err("请选择更小的扫描目录，接口选择器最多显示 5000 个接口".into());
            }
            let choices: Vec<_> = selected_routes
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    PickItem::new(&i.to_string(), &r.key()).description(&format!(
                        "{} · {}:{}",
                        r.op["summary"].as_str().unwrap_or_default(),
                        r.file,
                        r.line + 1
                    ))
                })
                .collect();
            let picked =
                host::pick_many("搜索并选择要上传的接口", &choices)?.ok_or(Error::Cancelled)?;
            selected_routes = picked
                .iter()
                .filter_map(|s| s.parse::<usize>().ok().and_then(|i| catalog.routes.get(i)))
                .collect();
            if selected_routes.is_empty() {
                return Ok(());
            }
        }
        let doc = catalog.document(&selected_routes)?;
        if id == "preview" {
            return host::open_content_tab(&ContentTab {
                key: format!("preview-{key}"),
                title: "Apifox · OpenAPI".into(),
                file_name: Some("openapi.json".into()),
                language: Some("json".into()),
                read_only: true,
                content: serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?,
                ..Default::default()
            });
        }
        if settings.target.project == 0 {
            return Err("请先使用「配置 Apifox 目标项目」绑定项目 ID".into());
        }
        let mut next = BTreeMap::new();
        let auto = matches!(id, "timer" | "auto");
        if auto {
            if !catalog.warnings.is_empty() {
                return Err(
                    "有未解析的声明，已暂停本次自动上传。请检查侧栏提示并使用手动上传。".into(),
                );
            }
            let notes = digest(catalog.notes.join("\n"));
            if id == "timer" && !catalog.notes.is_empty() && notes != settings.approved_notes {
                return Err("出现新的响应类型提示，请核对侧栏并重新开启自动同步。".into());
            }
            settings.approved_notes = notes;
            let task = host::begin_task("比对接口与模型变更", true);
            for (i, route) in selected_routes.iter().enumerate() {
                if i.is_multiple_of(20) {
                    if task.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    task.report(i as u32, Some(selected_routes.len() as u32), None);
                }
                let single = catalog.document(&[route])?;
                next.insert(route.key(), digest(single.to_string()));
            }
        }
        let mut payload = doc;
        if id == "timer" {
            selected_routes.retain(|r| settings.synced.get(&r.key()) != next.get(&r.key()));
            if selected_routes.is_empty() {
                if settings.synced != next {
                    settings.synced = next;
                    settings.save(&key)?;
                }
                return Ok(());
            }
            payload = catalog.document(&selected_routes)?;
        } else {
            let names = selected_routes
                .iter()
                .take(6)
                .map(|r| r.key())
                .collect::<Vec<_>>()
                .join("\n");
            let more = if selected_routes.len() > 6 {
                "\n…"
            } else {
                ""
            };
            let mode = if auto {
                "首次上传全部接口，之后保存时自动上传变更，包括新增的接口。"
            } else {
                "仅上传本次选择。"
            };
            let warnings = if warnings.is_empty() {
                String::new()
            } else {
                format!(
                    "\n有 {} 条提示，首条为 {}。请核对侧栏后确认。",
                    warnings.len(),
                    warnings[0]
                )
            };
            let details = format!(
                "{}\n扫描范围 /{} · {} 个接口\n{names}{more}\n{mode}同路径和方法将合并，不删除远端资源。{warnings}",
                settings.target.label(),
                settings.scope,
                selected_routes.len()
            );
            if !host::confirm(
                if auto {
                    "开启保存时自动同步？"
                } else {
                    "上传到 Apifox？"
                },
                &details,
            )? {
                return Ok(());
            }
        }
        let _task = host::begin_task("同步至 Apifox", false);
        let result = settings.target.upload(&payload, selected_routes.len())?;
        if auto {
            settings.auto = true;
            settings.synced = next;
            settings.save(&key)?;
        }
        host::notify(Level::Info, TITLE, &result);
        Ok(())
    }

    fn saved(&mut self, ctx: &Invocation, events: &[Event]) -> Result<(), Error> {
        let Some(project) = ctx.project() else {
            return Ok(());
        };
        let root = project.root()?.replace('\\', "/");
        let key = digest(&root);
        let settings = Settings::get(&key)?;
        if !settings.auto {
            return Ok(());
        }
        if events.iter().any(|e|matches!(e,Event::FileSaved(path) if local(&root,path).is_some_and(|s|within(&s,&settings.scope) && scan::supported(&s)))) {
            host::schedule(&key,1500)?;
        }else if events.iter().any(|e|matches!(e,Event::Timer(k) if *k==key)) {
            self.execute("timer",ctx)?;
        }
        Ok(())
    }
}

impl Plugin for ApifoxSync {
    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        if id == "timer" {
            return Err(Error::NotFound(id.into()));
        }
        self.execute(id, ctx)?;
        Ok(None)
    }
    fn handle_events(&mut self, events: &[Event], ctx: &Invocation) {
        if let Err(e) = self.saved(ctx, events)
            && e != Error::Cancelled
        {
            host::notify(Level::Warning, TITLE, &format!("保存时同步未完成。{e}"));
        }
    }
}

impl Views for ApifoxSync {
    fn render(
        &mut self,
        _view: &str,
        _viewport: Option<Viewport>,
        ctx: &Invocation,
    ) -> Result<View, Error> {
        let Some(project) = ctx.project() else {
            return Ok(View::new(Body::Message("打开项目后扫描接口".into())));
        };
        let key = digest(project.root()?.replace('\\', "/"));
        let settings = Settings::get(&key)?;
        let index: Index = host::storage::get(&format!("{key}.index"))?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let mut items = vec![
            TreeItem::new("scope", &format!("扫描目录 /{}", settings.scope)).detail(&format!(
                "URL 前缀 {}",
                if settings.prefix.is_empty() {
                    "沿用源码"
                } else {
                    &settings.prefix
                }
            )),
            TreeItem::new("configure", &settings.target.label()),
            TreeItem::new(
                "auto",
                if settings.auto {
                    "保存时同步已开启"
                } else {
                    "保存时同步已关闭"
                },
            ),
        ];
        if index.entries.is_empty() {
            items.push(TreeItem::new("scan", "扫描已保存的源码").detail("Python · Go · Java"));
        }
        if !index.warnings.is_empty() {
            items.push(
                TreeItem::new("warnings", &format!("{} 条扫描提示", index.warnings.len()))
                    .expandable(true),
            );
            for (i, text) in index.warnings.iter().take(80).enumerate() {
                items.push(TreeItem::new(&format!("warn-{i}"), text).parent("warnings"));
            }
        }
        let mut groups = BTreeMap::<String, Vec<usize>>::new();
        for (i, (_, _, file, _)) in index.entries.iter().enumerate() {
            groups.entry(file.clone()).or_default().push(i);
        }
        for (n, (file, rows)) in groups.iter().enumerate() {
            let parent = format!("group-{n}");
            items.push(
                TreeItem::new(&parent, file)
                    .detail(&format!("{} 个接口", rows.len()))
                    .expandable(groups.len() <= 3),
            );
            for i in rows {
                let (name, summary, _, _) = &index.entries[*i];
                items.push(
                    TreeItem::new(&format!("item-{i}"), name)
                        .parent(&parent)
                        .detail(summary),
                );
            }
        }
        let mut view = View::new(Body::Tree(items)).status(&format!(
            "上次扫描 {} 个接口 · 双击定位源码",
            index.entries.len()
        ));
        for (id, label, icon) in [
            ("scan", "刷新", "refresh"),
            ("scope", "范围", "folder"),
            ("preview", "预览", "file"),
            ("select", "选择上传", "send"),
            ("configure", "目标", "settings"),
            (
                "auto",
                if settings.auto {
                    "关闭自动同步"
                } else {
                    "开启自动同步"
                },
                if settings.auto { "stop" } else { "run" },
            ),
        ] {
            view = view.button(Button::new(id, label).icon(icon));
        }
        Ok(view)
    }

    fn handle(&mut self, _view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        match event {
            ViewEvent::Button(id) => self.execute(&id, ctx),
            ViewEvent::Activate(id)
                if matches!(id.as_str(), "scan" | "configure" | "auto" | "scope") =>
            {
                self.execute(&id, ctx)
            }
            ViewEvent::Activate(id) if id.starts_with("item-") => {
                let root = ctx
                    .project()
                    .ok_or("请先打开项目")?
                    .root()?
                    .replace('\\', "/");
                let data =
                    host::storage::get(&format!("{}.index", digest(&root)))?.ok_or("请重新扫描")?;
                let index: Index = serde_json::from_str(&data).map_err(|_| "请重新扫描")?;
                let (_, _, file, line) = id[5..]
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| index.entries.get(n))
                    .ok_or(Error::Stale)?;
                host::open_location(&format!("{root}/{file}"), *line as u32, 0)
            }
            _ => Ok(()),
        }
    }
}
