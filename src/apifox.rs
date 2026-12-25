use openidea_plugin::{Error, HttpRequest, host};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Target {
    pub project: u64,
    pub module: Option<u64>,
    pub branch: Option<u64>,
    pub folder: Option<u64>,
}

impl Target {
    pub fn label(&self) -> String {
        if self.project == 0 {
            return "尚未绑定 Apifox 项目".into();
        }
        format!(
            "项目 {} · {} · {} · {}",
            self.project,
            self.module
                .map_or("默认模块".into(), |n| format!("模块 {n}")),
            self.branch.map_or("主分支".into(), |n| format!("分支 {n}")),
            self.folder
                .map_or("根目录".into(), |n| format!("接口目录 {n}"))
        )
    }

    pub fn configure(&self) -> Result<Self, Error> {
        let project = host::input(
            "Apifox 项目 ID（必填）",
            (self.project > 0)
                .then(|| self.project.to_string())
                .as_deref(),
        )?
        .ok_or(Error::Cancelled)?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or("项目 ID 应为正整数")?;
        let mut options = [None; 3];
        for (i, (prompt, prev)) in [
            ("模块 ID，留空使用默认模块", self.module),
            ("分支 ID，留空使用主分支", self.branch),
            ("接口目录 ID，留空使用根目录", self.folder),
        ]
        .into_iter()
        .enumerate()
        {
            let current = prev
                .filter(|_| project == self.project)
                .map(|n| n.to_string());
            let input = host::input(prompt, current.as_deref())?.ok_or(Error::Cancelled)?;
            if !input.trim().is_empty() {
                options[i] = Some(
                    input
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("ID 应为正整数，使用默认值请留空")?,
                );
            }
        }
        Ok(Self {
            project,
            module: options[0],
            branch: options[1],
            folder: options[2],
        })
    }

    pub fn upload(&self, doc: &Value, expected: usize) -> Result<String, Error> {
        if self.project == 0 {
            return Err("请先在 Apifox Sync 中配置目标项目".into());
        }
        if !host::secret_is_set("apifox-token") {
            return Err("请在设置 → 插件 → Apifox Sync → Secrets 配置 Apifox Access Token，并授予密钥和网络权限".into());
        }
        let mut opts = json!({
            "endpointOverwriteBehavior":"AUTO_MERGE", "schemaOverwriteBehavior":"AUTO_MERGE",
            "deleteUnmatchedResources":false, "updateFolderOfChangedEndpoint":false, "prependBasePath":false
        });
        for (k, id) in [
            ("moduleId", self.module),
            ("targetBranchId", self.branch),
            ("targetEndpointFolderId", self.folder),
        ] {
            if let Some(n) = id {
                opts[k] = json!(n);
            }
        }
        let body = json!({"input":doc.to_string(),"options":opts}).to_string();
        if body.len() > 8 * 1024 * 1024 {
            return Err("导入内容超过 8 MiB，请缩小同步范围".into());
        }
        let url = format!(
            "https://api.apifox.com/v1/projects/{}/import-openapi?locale=zh-CN",
            self.project
        );
        let mut req = HttpRequest::post(&url, body)
            .header("Authorization", "Bearer {{secret:apifox-token}}")
            .header("Content-Type", "application/json")
            .header("X-Apifox-Api-Version", "2024-03-28");
        req.timeout_ms = Some(30000);
        // 不把服务端错误体、请求头或文档回显到日志。
        let res = host::fetch(&req).map_err(|e| match e {
            Error::Denied(_) => Error::Failed("请为插件授权 api.apifox.com 和 Secrets".into()),
            _ => Error::Failed("Apifox 请求未完成，请核对网络和远端导入结果，再手动重试".into()),
        })?;
        if !(200..300).contains(&res.status) {
            let reason = match res.status {
                401 => "访问令牌无效或已过期",
                403 => "无项目或分支写入权限",
                404 => "请核对项目 ID",
                429 => "请求过于频繁，请稍后再试",
                _ => "请检查文档格式、目标模块、分支和目录 ID",
            };
            return Err(format!("Apifox HTTP {}，{reason}", res.status).into());
        }
        let v: Value = serde_json::from_slice(&res.body)
            .map_err(|_| "Apifox 返回内容无法解析，未更新同步记录")?;
        let counters = v
            .pointer("/data/counters")
            .and_then(Value::as_object)
            .ok_or("未收到导入计数，请在 Apifox 确认结果")?;
        let count = |key: &str| counters.get(key).and_then(Value::as_u64).unwrap_or(0);
        let (created, updated, ignored) = (
            count("endpointCreated"),
            count("endpointUpdated"),
            count("endpointIgnored"),
        );
        let failed = counters
            .iter()
            .any(|(k, v)| k.ends_with("Failed") && v.as_u64() != Some(0));
        let summary = format!(
            "接口新增 {created}，更新 {updated}，跳过 {ignored}，失败 {}。模型失败 {}",
            count("endpointFailed"),
            count("schemaFailed")
        );
        if failed || created.saturating_add(updated).saturating_add(ignored) != expected as u64 {
            return Err(format!(
                "导入结果与提交的 {expected} 个接口不符，未更新同步记录。{summary}"
            )
            .into());
        }
        Ok(summary)
    }
}
