use openidea_apifox_sync::ApifoxSync;
use openidea_plugin::{
    Event, HttpResponse, Plugin,
    mock::MockHost,
    views::{Body, Views},
};
use serde_json::{Value as V, json};

const SOURCE: &str =
    "@app.get('/status')\ndef status(): pass\n@app.post('/items')\ndef create(data: Item): pass";
const MODEL: &str = "class Item(BaseModel):\n    name: str";
const CAPS: &[&str] = &[
    "project.read",
    "storage",
    "editor.read",
    "secrets",
    "net:api.apifox.com",
    "events",
];

fn host() -> MockHost {
    let h = MockHost::install().with_capabilities(CAPS);
    h.add_file("web/api.py", SOURCE);
    h.add_file("web/models.py", MODEL);
    h.add_file("tests/other.py", "@app.get('/ignore')\ndef test(): pass");
    h.set_secret("apifox-token", "only-for-mock");
    for value in ["42", "7", "8", "9"] {
        h.answer_next_prompt(Some(&[value]));
    }
    ApifoxSync
        .run_command("configure", &h.invocation(), None)
        .unwrap();
    h.on_fetch(|req|{
        let body:V=serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
        let spec:V=serde_json::from_str(body["input"].as_str().unwrap()).unwrap();
        let n=spec["paths"].as_object().unwrap().values().map(|v|v.as_object().unwrap().len()).sum::<usize>();
        Ok(HttpResponse{status:200,body:json!({"data":{"counters":{"endpointUpdated":n,"endpointFailed":0,"schemaFailed":0}}}).to_string().into_bytes(),..Default::default()})
    });
    h
}
fn saved(h: &MockHost, path: &str) {
    let mut plugin = ApifoxSync;
    for _ in 0..2 {
        plugin.handle_events(&[Event::FileSaved(path.into())], &h.invocation());
    }
    assert_eq!(h.timers().len(), 1);
    let (key, delay) = h.timers().into_iter().next().unwrap();
    assert_eq!(delay, 1500);
    plugin.handle_events(&[h.fire_timer(&key).unwrap()], &h.invocation());
}

#[test]
fn offline_scan_cancel_and_select_upload_only_one_operation() {
    let h = host();
    let ctx = h.invocation();
    let mut plugin = ApifoxSync;
    plugin.run_command("scan", &ctx, None).unwrap();
    let view = plugin.render("routes", None, &ctx).unwrap();
    let Body::Tree(rows) = view.body else {
        panic!()
    };
    assert_eq!(
        rows.iter().filter(|r| r.key.starts_with("item-")).count(),
        2
    );
    plugin.run_command("preview", &ctx, None).unwrap();
    h.answer_next_prompt(None);
    plugin.run_command("sync", &ctx, None).unwrap();
    assert!(h.requests().is_empty());
    h.answer_next_prompt(Some(&["1"]));
    h.answer_next_prompt(Some(&["yes"]));
    plugin.run_command("select", &ctx, None).unwrap();
    let sent = &h.requests()[0];
    assert_eq!(
        sent.url,
        "https://api.apifox.com/v1/projects/42/import-openapi?locale=zh-CN"
    );
    assert_eq!(sent.method, "POST");
    assert!(
        sent.headers
            .contains(&("Authorization".into(), "Bearer only-for-mock".into()))
    );
    assert!(
        sent.headers
            .contains(&("X-Apifox-Api-Version".into(), "2024-03-28".into()))
    );
    let body: V = serde_json::from_slice(sent.body.as_ref().unwrap()).unwrap();
    assert_eq!(body["options"]["moduleId"], 7);
    assert_eq!(body["options"]["targetBranchId"], 8);
    assert_eq!(body["options"]["targetEndpointFolderId"], 9);
    assert_eq!(body["options"]["endpointOverwriteBehavior"], "AUTO_MERGE");
    assert_eq!(body["options"]["deleteUnmatchedResources"], false);
    let doc: V = serde_json::from_str(body["input"].as_str().unwrap()).unwrap();
    assert!(doc["paths"]["/status"].is_object());
    assert!(doc["components"]["schemas"].as_object().unwrap().is_empty());
    assert!(!body.to_string().contains("web/api.py"));
    assert!(!h.storage().values().any(|s| s.contains("only-for-mock")));
}

#[test]
fn saves_debounce_diff_nested_models_and_ignore_drafts() {
    let h = host();
    let ctx = h.invocation();
    let mut plugin = ApifoxSync;
    plugin.handle_events(&[Event::FileSaved("web/api.py".into())], &ctx);
    assert!(h.timers().is_empty());
    h.answer_next_prompt(Some(&["confirm"]));
    plugin.run_command("auto", &ctx, None).unwrap();
    h.open_editor(
        "/project/web/api.py",
        "python",
        "@app.get('/draft')\ndef draft(): pass",
        &[],
    );
    saved(&h, "/project/web/api.py");
    assert_eq!(h.requests().len(), 1);
    h.add_file("web/models.py", &format!("{MODEL}\n    qty: int"));
    saved(&h, "web/models.py");
    assert_eq!(h.requests().len(), 2);
    let body: V = serde_json::from_slice(h.requests()[1].body.as_ref().unwrap()).unwrap();
    let data = body["input"].as_str().unwrap();
    assert!(data.contains("qty") && data.contains("/items"));
    assert!(!data.contains("/draft") && !data.contains("/status"));
    saved(&h, "web/models.py");
    assert_eq!(h.requests().len(), 2);
    plugin.run_command("auto", &ctx, None).unwrap();
    plugin.handle_events(&[Event::FileSaved("web/models.py".into())], &ctx);
    assert!(h.timers().is_empty());
}

#[test]
fn partial_failure_keeps_previous_fingerprints() {
    let h = host();
    h.answer_next_prompt(Some(&["yes"]));
    ApifoxSync
        .run_command("auto", &h.invocation(), None)
        .unwrap();
    h.on_fetch(|_| {
        Ok(HttpResponse {
            status: 200,
            body: br#"{"data":{"counters":{"endpointUpdated":1,"schemaFailed":1}}}"#.to_vec(),
            ..Default::default()
        })
    });
    h.add_file("web/models.py", &format!("{MODEL}\n    changed: bool"));
    saved(&h, "web/models.py");
    saved(&h, "web/models.py");
    assert_eq!(h.requests().len(), 3);
    assert!(
        h.notifications()
            .last()
            .unwrap()
            .body
            .contains("未更新同步记录")
    );
}

#[test]
fn switches_and_unrelated_saves_do_not_reuse_target() {
    let h = host();
    h.add_file("other/api.py", "@app.get('/other')\ndef ping(): pass");
    h.answer_next_prompt(Some(&["web"]));
    h.answer_next_prompt(Some(&["/v1"]));
    ApifoxSync
        .run_command("scope", &h.invocation(), None)
        .unwrap();
    h.answer_next_prompt(Some(&["yes"]));
    ApifoxSync
        .run_command("auto", &h.invocation(), None)
        .unwrap();
    let req = h.requests();
    let data = String::from_utf8_lossy(req[0].body.as_ref().unwrap());
    assert!(data.contains("/v1/items") && !data.contains("/other"));
    ApifoxSync.handle_events(
        &[
            Event::FileSaved("/project/other/api.py".into()),
            Event::FileSaved("/project/web2/api.py".into()),
        ],
        &h.invocation(),
    );
    assert!(h.timers().is_empty());
    h.set_project_root(Some("/project2"));
    ApifoxSync.handle_events(
        &[Event::FileSaved("/project2/web/api.py".into())],
        &h.invocation(),
    );
    assert!(h.timers().is_empty());
    assert_eq!(h.requests().len(), 1);
}

#[test]
fn http_errors_do_not_enable_auto_or_echo_response() {
    let h = host();
    for status in [401, 403, 429, 500, 200] {
        h.on_fetch(move |_| {
            Ok(HttpResponse {
                status,
                body: b"private server details".to_vec(),
                ..Default::default()
            })
        });
        h.answer_next_prompt(Some(&["yes"]));
        let err = ApifoxSync
            .run_command("auto", &h.invocation(), None)
            .unwrap_err();
        assert!(!err.to_string().contains("private server details"));
        ApifoxSync.handle_events(&[Event::FileSaved("web/api.py".into())], &h.invocation());
        assert!(h.timers().is_empty());
    }
}

#[test]
fn saved_spec_must_be_confirmed() {
    let h = host();
    h.add_file("api.json",r#"{"openapi":"3.1.0","info":{"title":"API","version":"1"},"paths":{"/ping":{"get":{"responses":{"204":{"description":"OK"}}}}}}"#);
    h.open_editor("/project/api.json", "json", "{}", &[]);
    h.answer_next_prompt(None);
    ApifoxSync
        .run_command("spec", &h.invocation(), None)
        .unwrap();
    assert!(h.requests().is_empty());
    h.answer_next_prompt(Some(&["yes"]));
    ApifoxSync
        .run_command("spec", &h.invocation(), None)
        .unwrap();
    assert_eq!(h.requests().len(), 1);
}

#[test]
fn offline_mode_needs_no_secret_or_network() {
    let h = MockHost::install().with_capabilities(&["project.read", "storage", "events"]);
    h.add_file("app.py", "@app.get('/ping')\ndef ping(): pass");
    ApifoxSync
        .run_command("preview", &h.invocation(), None)
        .unwrap();
    assert!(h.requests().is_empty());
    assert!(
        ApifoxSync
            .run_command("timer", &h.invocation(), None)
            .is_err()
    );
}

#[test]
fn go_and_spring_auto_upload_the_changed_service_only() {
    let h = host();
    h.add_file(
        "service/routes.go",
        r#"package service
func routes(){
    api := r.Group("/api")
    api.GET("/books/:id", lookup)
}"#,
    );
    let controller = r#"
@RestController
@RequestMapping("/catalog")
public class ItemsController {
    @GetMapping("/items")
    public R<Book> list(@RequestParam String q) {return null;}
}"#;
    h.add_file("catalog/ItemsController.java", controller);
    h.answer_next_prompt(Some(&["yes"]));
    ApifoxSync
        .run_command("auto", &h.invocation(), None)
        .unwrap();
    assert_eq!(h.requests().len(), 1);
    h.add_file(
        "catalog/ItemsController.java",
        &controller.replace("/items", "/latest"),
    );
    saved(&h, "catalog/ItemsController.java");
    h.add_file(
        "service/routes.go",
        r#"package service
func routes(){
    api := r.Group("/api")
    api.GET("/books/:id", lookup)
    api.DELETE("/books/:id", remove)
}"#,
    );
    saved(&h, "service/routes.go");
    let requests = h.requests();
    assert_eq!(requests.len(), 3);
    for (request, path, verb) in [
        (&requests[1], "/catalog/latest", "get"),
        (&requests[2], "/api/books/{id}", "delete"),
    ] {
        let body: V = serde_json::from_slice(request.body.as_ref().unwrap()).unwrap();
        let doc: V = serde_json::from_str(body["input"].as_str().unwrap()).unwrap();
        assert_eq!(doc["paths"].as_object().unwrap().len(), 1);
        assert_eq!(doc["paths"][path].as_object().unwrap().len(), 1);
        assert!(doc["paths"][path][verb].is_object());
    }
}

#[test]
fn current_file_uses_project_mounts_and_never_sends_the_source() {
    let h = host();
    h.add_file("web/api.py", "from api.routes import router as entries\napp.include_router(entries, prefix='/v2')\n@app.get('/ignore')\ndef ignore(): pass");
    h.add_file("web/api/routes.py","router = APIRouter()\n@router.get('/products')\ndef products(): return 'private implementation'");
    h.open_editor("/project/web/api/routes.py", "python", "", &[]);
    h.answer_next_prompt(Some(&["yes"]));
    ApifoxSync
        .run_command("current", &h.invocation(), None)
        .unwrap();
    let requests = h.requests();
    let body = String::from_utf8_lossy(requests[0].body.as_ref().unwrap());
    assert!(body.contains("/v2/products"));
    assert!(!body.contains("private implementation") && !body.contains("/ignore"));
}
