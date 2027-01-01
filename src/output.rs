// SPDX-License-Identifier: Apache-2.0

use std::io::{self, IsTerminal, Write};
use std::time::Instant;

use anstream::{AutoStream, ColorChoice, stream::RawStream};
use comfy_table::{Attribute, Cell, CellAlignment, Color, Table, TableComponent, presets};
use datafusion::arrow::json::writer::{LineDelimited, WriterBuilder};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
use serde_json::Value;

use crate::cli::Format;
use crate::error::{Error, Result};

pub fn supports_color(stream: impl RawStream) -> bool {
    // Keep redirected results plain even when CLICOLOR_FORCE is set.
    stream.is_terminal() && AutoStream::choice(&stream) != ColorChoice::Never
}

pub fn style(enabled: bool, code: &str, text: &str) -> String {
    if enabled {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

pub fn safe(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            escaped.extend(c.escape_default());
        } else {
            escaped.push(c);
        }
    }
    escaped
}

struct Column {
    header: String,
    numeric: bool,
}

impl Column {
    fn admin_cell(&mut self, value: Value) -> Cell {
        self.numeric |= value.is_number();
        match value {
            Value::Null => Cell::new("–"),
            Value::String(s) => {
                let cell = Cell::new_owned(safe(&s));
                match (self.header.as_str(), s.as_str()) {
                    ("state", "CAUGHT UP") | ("status", "GREEN") => cell.fg(Color::Cyan),
                    ("state", "NO COMMIT" | "BEHIND") => cell.fg(Color::Yellow),
                    ("state", "OUT OF RANGE") | ("status", "RED") => cell.fg(Color::Red),
                    _ => cell,
                }
            }
            v => Cell::new(v),
        }
    }
}

/// Buffer at most one page for column widths. Machine output is streamed.
pub struct Output {
    format: Format,
    interactive: bool,
    start: Instant,
    columns: Vec<Column>,
    page: Vec<Vec<Cell>>,
    count: usize,
    out: io::BufWriter<io::Stdout>,
}

impl Output {
    pub fn new(format: Format, interactive: bool) -> Self {
        Self {
            format,
            interactive,
            start: Instant::now(),
            columns: Vec::new(),
            page: Vec::new(),
            count: 0,
            out: io::BufWriter::new(io::stdout()),
        }
    }

    pub fn table<'a, Row>(
        &mut self,
        headers: impl IntoIterator<Item = &'a str>,
        rows: impl IntoIterator<Item = Row>,
    ) -> Result<()>
    where
        Row: IntoIterator<Item = Value>,
        Row::IntoIter: ExactSizeIterator,
    {
        self.columns = headers
            .into_iter()
            .map(|header| Column {
                header: header.into(),
                numeric: false,
            })
            .collect();
        for row in rows {
            let row = row.into_iter();
            if row.len() != self.columns.len() {
                return Err(Error::Command(format!(
                    "Expected {} columns, got {}",
                    self.columns.len(),
                    row.len()
                )));
            }
            if self.format == Format::Table {
                let values = row
                    .zip(&mut self.columns)
                    .map(|(value, column)| column.admin_cell(value))
                    .collect();
                self.push(values)?;
            } else {
                let item = Value::Object(
                    self.columns
                        .iter()
                        .map(|c| c.header.clone())
                        .zip(row)
                        .collect(),
                );
                self.json(item.to_string().as_bytes())?;
            }
        }
        Ok(())
    }

    pub fn batch(&mut self, batch: &RecordBatch) -> Result<()> {
        if self.columns.is_empty() {
            for field in batch.schema().fields() {
                let name = field.name();
                if self.format != Format::Table && self.columns.iter().any(|c| &c.header == name) {
                    return Err(Error::Command(format!(
                        "Duplicate JSON field {name}. Give each column a distinct alias."
                    )));
                }
                self.columns.push(Column {
                    header: if self.format == Format::Table {
                        format!("{}\n{}", safe(name), safe(&field.data_type().to_string()))
                    } else {
                        name.clone()
                    },
                    numeric: field.data_type().is_numeric(),
                });
            }
        }
        if batch.num_rows() == 0 {
            return Ok(());
        }
        if self.format == Format::Table {
            let options = FormatOptions::new().with_null("NULL");
            let formatters = batch
                .columns()
                .iter()
                .map(|array| ArrayFormatter::try_new(array.as_ref(), &options))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for i in 0..batch.num_rows() {
                let row = formatters
                    .iter()
                    .map(|f| Cell::new_owned(safe(&f.value(i).to_string())))
                    .collect();
                self.push(row)?;
            }
        } else {
            let mut writer = WriterBuilder::new()
                .with_explicit_nulls(true)
                .build::<_, LineDelimited>(Vec::new());
            writer.write(batch)?;
            writer.finish()?;
            for row in writer
                .into_inner()
                .split(|b| *b == b'\n')
                .filter(|row| !row.is_empty())
            {
                self.json(row)?;
            }
        }
        Ok(())
    }

    fn json(&mut self, row: &[u8]) -> Result<()> {
        if self.format == Format::Json {
            self.out
                .write_all(if self.count == 0 { b"[" } else { b"," })?;
        }
        self.out.write_all(row)?;
        if self.format == Format::Jsonl {
            self.out.write_all(b"\n")?;
        }
        self.count += 1;
        Ok(())
    }

    fn push(&mut self, row: Vec<Cell>) -> Result<()> {
        self.page.push(row);
        self.count += 1;
        if self.page.len() == 100 {
            self.flush_page()?;
        }
        Ok(())
    }

    fn flush_page(&mut self) -> Result<()> {
        let header = self
            .columns
            .iter()
            .map(|c| Cell::new(&c.header).add_attribute(Attribute::Bold));
        let mut table = Table::new();
        table
            .load_preset(presets::NOTHING)
            .set_style(TableComponent::HeaderLines, '─')
            .set_header(header)
            .add_rows(self.page.drain(..));
        let terminal = self.interactive && io::stdout().is_terminal();
        if terminal {
            table
                .set_style(TableComponent::MiddleHeaderIntersections, '─')
                .set_style(TableComponent::BottomBorderIntersections, '─')
                .set_style(TableComponent::BottomBorder, '─');
        }
        if self.interactive && supports_color(io::stdout()) {
            table.style_text_only();
        } else {
            table.force_no_tty();
        }
        for (column, meta) in table.column_iter_mut().zip(&self.columns) {
            column.set_padding((if column.index == 0 { 0 } else { 2 }, 0));
            if meta.numeric {
                column.set_cell_alignment(CellAlignment::Right);
            }
        }
        // Avoid joining a second copy of the whole page for wide results.
        let indent = if terminal { "  " } else { "" };
        for line in table.lines() {
            writeln!(self.out, "{indent}{}", line.trim_end())?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        match self.format {
            Format::Json if self.count == 0 => writeln!(self.out, "[]")?,
            Format::Json => writeln!(self.out, "]")?,
            Format::Jsonl => (),
            Format::Table
                if !self.page.is_empty() || (self.count == 0 && !self.columns.is_empty()) =>
            {
                self.flush_page()?
            }
            Format::Table => (),
        }
        self.out.flush()?;
        if self.interactive {
            if self.columns.is_empty() {
                writeln!(io::stderr().lock())?;
                return Ok(());
            }
            let color = supports_color(io::stderr());
            let n = self.count;
            let status = format!("{n} row{}", if n == 1 { "" } else { "s" });
            let summary = format!(
                "{status}  ·  {:.1} ms",
                self.start.elapsed().as_secs_f64() * 1000.0
            );
            writeln!(
                io::stderr().lock(),
                "  {} {}\n",
                style(color, "38;2;104;225;198", "✓"),
                style(color, "2", &summary)
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Format, Output};

    #[test]
    fn dynamic_rows_reject_missing_and_extra_columns_before_output() {
        for format in [Format::Table, Format::Json, Format::Jsonl] {
            for row in [vec![json!(7)], vec![json!(7), json!(42), json!(99)]] {
                let mut output = Output::new(format, false);
                let result = output.table(vec!["bucket", "offset"], [row]);
                assert!(result.is_err());
                assert_eq!(output.count, 0);
                assert!(output.out.buffer().is_empty());
            }
        }
    }
}
