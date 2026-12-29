//! Wraps a `ToolRegistration` from a plugin into a `Tool` impl.

use async_trait::async_trait;
use serde_json::Value;

use mew_hooks::ToolRegistration;

/// A `Tool` implementation wrapping a plugin-registered tool.
pub struct DynamicTool {
    reg: ToolRegistration,
    schema: Value,
}

impl DynamicTool {
    pub fn new(reg: ToolRegistration) -> Self {
        let schema = reg.input_schema.clone();
        Self { reg, schema }
    }
}

#[async_trait]
impl mew_tools::Tool for DynamicTool {
    fn name(&self) -> &str {
        &self.reg.name
    }

    fn description(&self) -> &str {
        &self.reg.description
    }

    fn schema(&self) -> &Value {
        &self.schema
    }

    fn sensitivity(&self) -> mew_tools::Sensitivity {
        mew_tools::Sensitivity::Mutating
    }

    async fn execute(
        &self,
        ctx: mew_tools::ToolCtx,
        input: Value,
    ) -> Result<mew_hooks::ToolOutput, mew_tools::ToolError> {
        let meta = mew_hooks::ToolCallMeta {
            session_id: ctx.session_id.to_string(),
            cwd: ctx.cwd.to_string_lossy().into_owned(),
            call_id: ctx.call_id.clone(),
        };
        let result = (self.reg.execute)(input, meta).await;
        Ok(mew_hooks::ToolOutput {
            output: result,
            error: String::new(),
            diff: None,
            metadata: None,
            file_delta: None,
            images: vec![],
        })
    }
}
