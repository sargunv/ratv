//! Text and JSON rendering for command results.

use std::io::{self, IsTerminal, Write};

use serde::Serialize;

use crate::error::Result;

/// Where and how results are printed.
#[derive(Debug, Clone, Copy)]
pub struct Output {
    /// Print JSON instead of plain text.
    pub json: bool,
    /// Stdout is a terminal (tables get headers and alignment).
    pub tty: bool,
}

impl Output {
    pub fn new(json: bool) -> Self {
        Self {
            json,
            tty: io::stdout().is_terminal(),
        }
    }

    /// Print one line of text.
    pub fn line(&self, text: impl AsRef<str>) -> Result<()> {
        let mut out = io::stdout().lock();
        writeln!(out, "{}", text.as_ref())?;
        out.flush()?;
        Ok(())
    }

    /// Print a value as one line of compact JSON.
    pub fn json<T: Serialize + ?Sized>(&self, value: &T) -> Result<()> {
        let text = serde_json::to_string(value)
            .map_err(|e| crate::error::CliError::Other(format!("JSON encoding failed: {e}")))?;
        self.line(text)
    }

    /// Print rows: an aligned table with a header on a terminal, otherwise
    /// tab-separated values without a header.
    pub fn table(&self, headers: &[&str], rows: &[Vec<String>]) -> Result<()> {
        let mut out = io::stdout().lock();
        if !self.tty {
            for row in rows {
                writeln!(out, "{}", row.join("\t"))?;
            }
            out.flush()?;
            return Ok(());
        }
        let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
        for row in rows {
            for (i, cell) in row.iter().enumerate() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
        let render = |cells: &mut dyn Iterator<Item = &str>| {
            let mut line = String::new();
            for (i, cell) in cells.enumerate() {
                if i + 1 == widths.len() {
                    line.push_str(cell);
                } else {
                    let pad = widths[i] - cell.chars().count();
                    line.push_str(cell);
                    line.extend(std::iter::repeat_n(' ', pad + 2));
                }
            }
            line
        };
        writeln!(out, "{}", render(&mut headers.iter().copied()))?;
        for row in rows {
            writeln!(out, "{}", render(&mut row.iter().map(String::as_str)))?;
        }
        out.flush()?;
        Ok(())
    }

    /// Print `key: value` pairs, skipping empty values, aligned on a terminal.
    pub fn fields(&self, pairs: &[(&str, Option<String>)]) -> Result<()> {
        let width = pairs.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
        let mut out = io::stdout().lock();
        for (key, value) in pairs {
            if let Some(value) = value {
                if self.tty {
                    writeln!(out, "{key:width$}  {value}")?;
                } else {
                    writeln!(out, "{key}\t{value}")?;
                }
            }
        }
        out.flush()?;
        Ok(())
    }
}

/// Render an optional value as a table cell.
pub fn cell<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "-".to_string(), |v| v.to_string())
}

/// Format seconds as `H:MM:SS` or `M:SS`.
pub fn clock(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_formats() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(83.4), "1:23");
        assert_eq!(clock(5025.0), "1:23:45");
        assert_eq!(clock(-3.0), "0:00");
    }
}
