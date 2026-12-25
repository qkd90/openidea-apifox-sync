# Apifox Sync for OpenIDEA

在 OpenIDEA 中扫描 Python、Go、Java 接口，预览 OpenAPI，按接口、文件、目录或整个扫描范围同步到 Apifox。开启保存时同步后，只发送新增或发生变化的接口及其关联模型。

[下载最新安装包](https://github.com/qkd90/openidea-apifox-sync/releases/latest) · [Apifox 官方导入 API](https://apifox-openapi.apifox.cn/api-173409873) · [OpenIDEA 插件文档](https://openidea.sh/zh/plugins/quickstart)

## 安装和首次使用

1. 从 Releases 下载 `qkd90.apifox-sync-0.1.1.oiplugin`，在 OpenIDEA 的 **设置 → 插件 → 从插件包文件安装** 中打开。需要插件 API 1.21 或更高的兼容版本。从 v0.1.1 起由发布者 qkd90 签名。手动安装前可用同页的 SHA256SUMS 核对。
2. 打开后端项目。按 `Ctrl+Shift+A`，搜索 `Apifox Sync`，选择 **打开接口列表**。也可以直接打开左侧 Apifox Sync 工具窗口。
3. 右键项目树中的服务目录，选 **Apifox Sync → 设置扫描目录与路径前缀**。扫描目录使用相对路径，应包含路由注册文件、处理器和模型。默认不附加 URL 前缀。一个项目有多个服务时，建议每次只选一个服务。
4. 保存源码后点 **刷新**，双击接口可定位声明。点 **预览** 查看只读的 OpenAPI JSON。此时无需令牌或网络。
5. 在 Apifox 账号设置中创建 API 访问令牌，填入 **OpenIDEA → 设置 → 插件 → Apifox Sync → Secrets → Apifox 访问令牌**。授权 Secrets 和 `api.apifox.com` 网络访问。请勿把令牌放进项目文件。
6. 通过 **配置 Apifox 目标项目** 输入项目 ID。模块 ID、分支 ID、接口目录 ID 可留空，分别使用默认模块、主分支、根目录。它们都是数字 ID。首次使用建议明确填写测试分支 ID。
7. 点击 **选择上传**，搜索并勾选接口，确认目标、数量及扫描提示。也可以在编辑器或项目树右键上传当前文件或目录。上传前会重新读取已保存的源码。

## 保存时同步

在侧栏或查找操作中选择 **开启或关闭保存时同步**。默认关闭。首次开启需要确认一次全量上传，覆盖范围是当前设置的扫描目录，与上一次手动勾选的接口无关。首次全部成功后才会开启。

- 监听 OpenIDEA 的文件保存事件，连续保存合并为一次，等待约 1.5 秒后扫描磁盘版本。未保存的编辑内容、外部进程改文件、切换 Git 分支不会单独触发上传。
- 每个接口按 HTTP 方法和路径记录摘要，嵌套模型变化也会触发相关接口上传。只改函数内部实现通常不会产生请求。
- 接口和模型使用 `AUTO_MERGE`。不删除未匹配的资源，不移动已有接口目录。改名、改路径、删除本地接口后，需要自行核对远端旧记录。手写说明的合并结果由 Apifox 决定。
- 重复路由、缺失引用、歧义模型或未解析的路由声明会阻止自动提交。自定义泛型响应无法展开时，首次可核对提示后确认，后续出现新提示会暂停本次提交。
- 请求失败、部分失败或返回计数异常时，不推进本次同步记录。请先核对远端结果，再重新保存或手动同步。修改目标或范围会关闭自动同步并重置记录。

## 识别范围

| 来源 | 已支持的常见声明 | 需要注意 |
| --- | --- | --- |
| Python | FastAPI 工厂函数和装饰器、APIRouter 静态前缀、跨文件 include_router、Query 别名和约束、Pydantic BaseModel、部分 Flask 路由 | 支持关闭 /openapi.json 的应用。依赖注入内部的额外参数、运行时动态路由和未声明的返回结构无法完整还原 |
| Go | Gin、Echo 的大写方法注册和同文件 Group，Go 1.22+ 带方法的 ServeMux 路由，g.Meta、frame.Meta 的 path、method、summary、json、dc 等标签 | 直接注册的处理器主要提取方法、路径和路径参数。不会执行处理器推断请求体。跨函数路由组、复杂包别名和外部依赖需人工核对 |
| Java | Spring MVC 控制器、类级 RequestMapping、常见方法注解、路径参数、请求头、查询参数、RequestBody、简单 DTO 和 ResponseEntity、List 等容器 | 主要识别 public 方法和单个字面量路径。自定义泛型包装、继承、编译生成字段和运行期配置可能缺失 |
| 其他框架 | 在项目树右键现有 OpenAPI 3.x 或 Swagger 2.0 JSON，选择 **上传 OpenAPI JSON 文件** | 确认后上传完整文件，包含示例和服务器信息。此入口仅手动触发，不会应用源码路径前缀 |

静态扫描只分析常见声明。动态注册、路径常量拼接、参数转换、自定义序列化、多层泛型等场景请优先核对框架生成的文档。缺少响应声明时只给出成功响应描述。预览通过也不能保证与运行时契约完全一致。

## 示例

对于下面的 FastAPI 服务，把扫描目录设为 `backend`，附加 URL 前缀留空。预览结果中应有 `POST /v1/items`，请求体引用 `Item`，不会出现 `/private`。

```python
# backend/routes.py
from fastapi import APIRouter
from pydantic import BaseModel

router = APIRouter()

class Item(BaseModel):
    name: str

@router.post("/items", summary="新建商品", response_model=Item)
def create(item: Item):
    return item
```

```python
# backend/app.py
from fastapi import FastAPI
from .routes import router

app = FastAPI(openapi_url=None)
app.include_router(router, prefix="/v1")

@app.get("/private", include_in_schema=False)
def private():
    return {}
```

## 数据与权限

| 插件权限 | 用途 |
| --- | --- |
| `project.read` | 按所选目录读取磁盘上的路由、模型和手动选定的 OpenAPI 文档 |
| `storage` | 按项目保留扫描配置、接口索引与上次成功同步摘要 |
| `events` | 在已开启自动同步的项目中监听保存事件 |
| `editor.read`（可选） | 在编辑器右键操作时获取当前文件名 |
| `secrets`（可选） | 由 IDE 密钥库注入 Apifox 请求头，插件不读取令牌明文 |
| `net:api.apifox.com`（可选） | 只向 Apifox 官方接口提交所选范围的 OpenAPI 文档 |

- 只读项目文件，无项目写入、外部进程执行、遥测或任意主机访问权限。不会运行被扫描工程，也不会调用业务接口。
- 源码模式只向 `https://api.apifox.com` 提交生成的文档。文档包含路由、说明、字段名、类型、约束等元数据。上传前请检查这些内容是否适合目标项目。
- OpenIDEA 通过密钥库注入 Authorization 请求头。令牌由同一插件下的项目共享，目标项目、扫描范围、上次接口索引和同步摘要按本地项目根路径隔离。
- 每种语言命中 2500 个文件或源码总量超过 24 MiB 时，请缩小范围。单次导入请求体限制 8 MiB。源码需为 UTF-8。测试、构建、虚拟环境和常见依赖目录默认跳过。
- 切换电脑、移动工程、撤销权限或清除插件存储后，请重新核对配置。没有目标项目或密钥时仍可预览。

## 构建与测试

使用 Rust 2024 edition、`wasm32-wasip2` 和 [OpenIDEA 插件 CLI](https://github.com/l0ng-ai/openidea/tree/main/plugins)。SDK 固定到 OpenIDEA v0.1.58。

```sh
rustup target add wasm32-wasip2
cargo test --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked --example inspect -- ./backend
cargo run --locked --example inspect -- ./backend --json
openidea-plugin build
openidea-plugin check .
openidea-plugin pack --out dist/qkd90.apifox-sync-0.1.1.oiplugin
```

上面的打包命令仅供本地调试。维护者构建发布包时应向 `openidea-plugin pack` 传入 `--publisher qkd90` 和 `--key` 指定的仓库外密钥文件。

`inspect` 只执行静态扫描并将清单或文档输出到标准输出。自动化测试使用匿名样例和 SDK 的 MockHost，不需要 Apifox 账号。

## 维护者发版

在插件仓库的 `main` 分支执行下面的命令，把示例版本换成你的新版本号。也可以在 PowerShell 7 下运行 `.\release.ps1 -Version 0.1.2`。

```powershell
.\release.cmd 0.1.2
```

脚本会更新版本号和版本说明，运行测试、Clippy 和 Wasm 构建，用原发布者密钥签名并运行 `openidea-plugin check`。随后它会提交源码、同时推送 `main` 和对应标签，上传安装包及 `SHA256SUMS`，校验 GitHub 附件后发布 Release。

市场更新使用[官方登记仓库](https://github.com/l0ng-ai/openidea-plugins#publishing-a-plugin)的最新 `main` 作为起点，只在发布者的 Fork 新建独立分支，为 `plugins/qkd90.apifox-sync.toml` 追加版本记录。**最后打开终端显示的链接，检查差异并自行点击 Create pull request**。链接同时保存在 `dist/v0.1.2/PR.txt`。脚本不会提交 PR，也不会改动 Fork 的 `main`。

- 想先检查构建和签名，可运行 `.\release.cmd 0.1.2 --dry-run` 或 `.\release.ps1 -Version 0.1.2 -DryRun`。预演仅在临时副本中改版本，会读取远端状态，不会推送。首次登记尚未合并时，预演会使用 Fork 中的待审记录。
- 发布会带上本地尚未推送的提交，以及已跟踪的 Rust 源码、测试、示例、语言文件、图标、许可证和版本相关文件的修改。新源码请先用 `git add` 选定，部分暂存和范围外的修改会中止发布。先检查 `git status`，确认内容可以公开。
- 网络中断后，在工作区与本次发布提交一致时重新执行同一版本命令即可补传缺失附件。脚本拒绝覆盖冲突标签、同名不同内容的附件或已存在的其他分支内容。
- 环境需要 Git、GitHub CLI、Python 3.11+（或 Python 3.10 加 tomli）、Rust 工具链及 `wasm32-wasip2`。使用发布者账号的 GitHub CLI 登录或现有 Git 凭据管理器。默认密钥位于用户主目录下的 `.openidea-publisher/qkd90.key`。密钥须放在源码仓库外，严禁提交。
- 支持 `OPENIDEA_PYTHON`、`OPENIDEA_SIGNING_KEY` 和 `OPENIDEA_PLUGIN_CLI` 指定本机文件路径。Windows 会识别当前盘的 `OpenIDEADev` 工具链，也可指定 `OPENIDEA_DEV_HOME`。若没有现成的官方 CLI，首次运行会从锁定的 OpenIDEA 源码在 `target/openidea-cli` 下编译。
- 发布脚本位于 [release.py](.github/release.py)。运行 `python -I -B .github/test_release.py` 可在临时 Git 仓库测试发布及重试流程，测试只用模拟的 GitHub Release 和安装包。

## 许可证

插件源码使用 [MIT 许可证](LICENSE)，版权归 qkd90 所有。

## 参考

独立实现的社区插件，与 Apifox 和 OpenIDEA 官方没有隶属关系。交互参考 [Apifox Helper for IntelliJ IDEA](https://docs.apifox.com/apifox-idea-plugin) 与 [jhzhang09/apifox-helper-openidea](https://github.com/jhzhang09/apifox-helper-openidea)。
