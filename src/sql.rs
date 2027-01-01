// SPDX-License-Identifier: Apache-2.0

use datafusion::arrow::record_batch::RecordBatch;
use datafusion::execution::context::SQLOptions;
use datafusion::prelude::{SessionConfig, SessionContext};
use datafusion::sql::sqlparser::ast::Value;
use fluss_datafusion::register_fluss;
use futures::TryStreamExt;

use crate::error::Result;
use crate::output::Output;
use crate::{DEFAULT_DATABASE, Session};

impl Session {
    pub fn current_database(&self) -> String {
        if let Some(ctx) = self.context.get() {
            return ctx.copied_config().options().catalog.default_schema.clone();
        }
        self.initial_database
            .as_deref()
            .unwrap_or(DEFAULT_DATABASE)
            .to_owned()
    }

    async fn sql_context(&self) -> Result<&SessionContext> {
        self.context
            .get_or_try_init(|| async {
                let config = SessionConfig::new()
                    .with_default_catalog_and_schema("fluss", self.current_database())
                    .with_create_default_catalog_and_schema(false)
                    .with_information_schema(true);
                let ctx = SessionContext::new_with_config(config);
                register_fluss(&ctx, "fluss", self.connection().await?.clone()).await?;
                Ok(ctx)
            })
            .await
    }

    pub async fn use_database(&self, database: String) -> Result<()> {
        // SET accepts unknown schemas. Check Fluss before changing the session.
        self.connection()
            .await?
            .get_admin()?
            .get_database_info(&database)
            .await?;
        let name = Value::SingleQuotedString(database);
        self.sql_context()
            .await?
            .sql(&format!("SET datafusion.catalog.default_schema = {name}"))
            .await?;
        Ok(())
    }

    pub async fn sql(&self, sql: &str, out: &mut Output) -> Result<()> {
        let ctx = self.sql_context().await?;
        // Disable DDL until fluss-datafusion supports it.
        let options = SQLOptions::new().with_allow_ddl(false);
        let df = ctx.sql_with_options(sql, options).await?;
        let mut stream = df.execute_stream().await?;
        out.batch(&RecordBatch::new_empty(stream.schema()))?;
        while let Some(batch) = stream.try_next().await? {
            out.batch(&batch)?;
        }
        Ok(())
    }
}
