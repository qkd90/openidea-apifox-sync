use openidea_apifox_sync::scan::{Files, scan};
use serde_json::{Value as V, json};

fn spec(files: &[(&str, &str)]) -> V {
    let files: Files = files
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let cat = scan(&files, "");
    assert_eq!(cat.warnings, Vec::<String>::new());
    cat.document(&cat.routes.iter().collect::<Vec<_>>())
        .unwrap()
}

#[test]
fn python_factory_cross_file_prefix_nested_request() {
    let doc = spec(&[
        (
            "web/app.py",
            r#"
from fastapi import FastAPI
from alias.web.items.routes import router as items
def create_app():
    app = FastAPI(openapi_url=None)
    @app.get("/", include_in_schema=False)
    def assets(): pass
    app.include_router(items, prefix="/v2")
    return app
"#,
        ),
        (
            "web/items/routes.py",
            r#"
router = APIRouter(prefix="/products")
query = text(f"""
    select 'a'
    @router.post("/not-an-endpoint")
""")
@router.post(
    "/{sku}", summary="创建商品", response_model=List[models.Item],
    status_code=201
)
async def create(sku: int, data: models.Batch, request: Request,
    day: date | None = Query(None, alias="date"), db: Session = Depends(get_db)):
    pass
"#,
        ),
        (
            "web/items/models.py",
            r#"
class Hidden(BaseModel):
    secret: str
class Item(BaseModel):
    code: str = Field(..., max_length=16)
class Batch(BaseModel):
    items: list[Item] = Field(min_length=1)
    comment: str | None = None
"#,
        ),
    ]);
    assert_eq!(doc["paths"].as_object().unwrap().len(), 1);
    let op = &doc["paths"]["/v2/products/{sku}"]["post"];
    assert_eq!(op["summary"], "创建商品");
    assert_eq!(op["parameters"].as_array().unwrap().len(), 2);
    assert_eq!(op["parameters"][0]["schema"]["type"], "integer");
    assert_eq!(op["parameters"][1]["name"], "date");
    assert_eq!(op["parameters"][1]["required"], false);
    assert_eq!(
        op["responses"]["201"]["content"]["application/json"]["schema"]["items"]["$ref"],
        "#/components/schemas/Item"
    );
    let models = &doc["components"]["schemas"];
    assert_eq!(models.as_object().unwrap().len(), 2);
    assert_eq!(models["Batch"]["required"], json!(["items"]));
    assert_eq!(models["Batch"]["properties"]["items"]["minItems"], 1);
    assert_eq!(models["Item"]["properties"]["code"]["maxLength"], 16);
}

#[test]
fn go_groups_http_and_struct_tags() {
    let doc = spec(&[
        (
            "router.go",
            r#"
package shop
import model "example.net/demo/dto"
func setup() {
    api := r.Group("/api")
    v1 := api.Group("/v1")
    v1.GET("/orders/:id", handler)
    // v1.DELETE("/fake", handler)
    mux.HandleFunc("PATCH /orders/{id}", patch)
}
type SaveReq struct {
    frame.Meta `path:"/orders" method:"post" summary:"新建订单"`
    Data []*model.Item `json:"items" v:"required"`
    Internal string `json:"-"`
}
type FindReq struct {
    g.Meta `path:"/search" method:"get"`
    model.Filter
}
"#,
        ),
        (
            "dto/items.go",
            r#"
package dto
type Item struct {
    Price float64 `json:"price"`
}
type Filter struct {
    Q string `json:"q" v:"required"`
}
"#,
        ),
    ]);
    let paths = &doc["paths"];
    assert_eq!(paths.as_object().unwrap().len(), 4);
    assert_eq!(
        paths["/api/v1/orders/{id}"]["get"]["parameters"][0]["in"],
        "path"
    );
    assert_eq!(paths["/search"]["get"]["parameters"][0]["name"], "q");
    assert!(paths["/orders/{id}"]["patch"].is_object());
    let body = &paths["/orders"]["post"]["requestBody"]["content"]["application/json"]["schema"];
    assert_eq!(body["required"], json!(["items"]));
    assert_eq!(
        body["properties"]["items"]["items"]["$ref"],
        "#/components/schemas/dto.Item"
    );
    assert!(!doc.to_string().contains("Internal"));
}

#[test]
fn spring_mapping_parameters_and_generic_list() {
    let doc = spec(&[
        (
            "Catalog.java",
            r#"
@RestController
@RequestMapping("/api")
public class Catalog {
    @Operation(summary = "查询")
    @GetMapping(path = "/books/{id}")
    public ResponseEntity<List<Book>> list(@PathVariable Long id,
       @RequestParam(name="q", required=false) String query, @RequestHeader("X-Client") String client) {return null;}
    /* @DeleteMapping("/no") public void noop(){} */
    @RequestMapping(value="/books",method=RequestMethod.POST)
    public Book save(@Valid @RequestBody Book book) {return book;}
}
"#,
        ),
        (
            "Book.java",
            "public class Book { private String title; private int pages; }",
        ),
    ]);
    let get = &doc["paths"]["/api/books/{id}"]["get"];
    assert_eq!(get["summary"], "查询");
    assert_eq!(get["parameters"][0]["schema"]["format"], "int64");
    assert_eq!(get["parameters"][1]["name"], "q");
    assert_eq!(get["parameters"][1]["required"], false);
    assert_eq!(get["parameters"][2]["name"], "X-Client");
    assert_eq!(
        get["responses"]["200"]["content"]["application/json"]["schema"]["type"],
        "array"
    );
    assert!(doc["paths"]["/api/books"]["post"]["requestBody"].is_object());
    assert_eq!(
        doc["components"]["schemas"]["Book"]["properties"]["pages"]["type"],
        "integer"
    );
    assert_eq!(doc["paths"].as_object().unwrap().len(), 2);
}

#[test]
fn refuse_duplicates_and_unresolved_models() {
    let same = "@app.get('/orders')\ndef orders(): pass";
    let files = Files::from([("a.py".into(), same.into()), ("b.py".into(), same.into())]);
    let c = scan(&files, "/base");
    assert_eq!(c.routes[0].key(), "GET /base/orders");
    assert!(
        c.document(&[&c.routes[0], &c.routes[1]])
            .unwrap_err()
            .contains("重复")
    );
    let c = scan(
        &Files::from([(
            "a.py".into(),
            "@app.post('/orders')\ndef save(data: Missing): pass".into(),
        )]),
        "",
    );
    assert!(c.document(&[&c.routes[0]]).unwrap_err().contains("Missing"));
}

#[test]
fn sql_and_lua_multiline_strings_do_not_hide_later_routes() {
    let doc = spec(&[(
        "api.py",
        r#"
@app.get("/start")
def start():
    db.execute(f"""
        select "test"
    """)
    code = f'''
        # @app.post("/fake")
    '''
@app.delete("/end/{id}")
def end(id: int): pass
"#,
    )]);
    assert_eq!(doc["paths"].as_object().unwrap().len(), 2);
    assert!(doc["paths"]["/end/{id}"]["delete"].is_object());
}
