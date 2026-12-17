//! 严格的命令行参数解析：未知参数立即报错。

use std::collections::HashMap;

use crate::error::{CliError, CliResult};

#[derive(Clone, Copy)]
pub struct OptionDef {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub takes_value: bool,
}

impl OptionDef {
    pub const fn value(name: &'static str, aliases: &'static [&'static str]) -> Self {
        Self {
            name,
            aliases,
            takes_value: true,
        }
    }

    pub const fn flag(name: &'static str, aliases: &'static [&'static str]) -> Self {
        Self {
            name,
            aliases,
            takes_value: false,
        }
    }
}

pub struct ParsedArgs {
    values: HashMap<&'static str, Vec<String>>,
    positionals: Vec<String>,
}

impl ParsedArgs {
    pub fn parse(tokens: &[String], schema: &[OptionDef]) -> CliResult<Self> {
        let mut canonical: HashMap<&'static str, &'static str> = HashMap::new();
        let mut takes_value: HashMap<&'static str, bool> = HashMap::new();
        for def in schema {
            canonical.insert(def.name.trim_start_matches('-'), def.name);
            for alias in def.aliases {
                canonical.insert(alias.trim_start_matches('-'), def.name);
            }
            takes_value.insert(def.name, def.takes_value);
        }

        let mut values: HashMap<&'static str, Vec<String>> = HashMap::new();
        let mut positionals = Vec::new();
        let mut i = 0usize;
        let mut options_done = false;
        while i < tokens.len() {
            let tok = &tokens[i];
            if !options_done && tok == "--" {
                options_done = true;
                i += 1;
                continue;
            }
            if !options_done && tok.starts_with('-') && tok != "-" {
                let raw = tok
                    .strip_prefix("--")
                    .or_else(|| tok.strip_prefix('-'))
                    .unwrap_or(tok);
                let (name_raw, inline_value) = match raw.split_once('=') {
                    Some((n, v)) => (n, Some(v.to_string())),
                    None => (raw, None),
                };
                let Some(&name) = canonical.get(name_raw) else {
                    return Err(CliError::argument_with(
                        format!("未知参数: {tok}"),
                        serde_json::json!({ "argument": tok }),
                    ));
                };
                let wants_value = *takes_value.get(name).unwrap_or(&true);
                if wants_value {
                    let value = if let Some(v) = inline_value {
                        v
                    } else {
                        i += 1;
                        let Some(next) = tokens.get(i) else {
                            return Err(CliError::argument(format!("参数 --{name} 缺少值")));
                        };
                        next.clone()
                    };
                    values.entry(name).or_default().push(value);
                } else {
                    let value = inline_value.unwrap_or_else(|| "true".to_string());
                    values.entry(name).or_default().push(value);
                }
            } else {
                positionals.push(tok.clone());
            }
            i += 1;
        }
        Ok(Self {
            values,
            positionals,
        })
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values
            .get(name)
            .and_then(|v| v.last())
            .map(String::as_str)
    }

    pub fn all(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }

    pub fn flag(&self, name: &str) -> bool {
        self.values
            .get(name)
            .and_then(|v| v.last())
            .is_some_and(|v| matches!(v.as_str(), "true" | "1" | "yes" | "on"))
    }

    pub fn require_positional(&self, index: usize, name: &str) -> CliResult<&str> {
        self.positionals
            .get(index)
            .map(String::as_str)
            .ok_or_else(|| CliError::argument(format!("缺少参数: {name}")))
    }

    pub fn expect_positional_count(&self, max: usize) -> CliResult<()> {
        if let Some(extra) = self.positionals.get(max) {
            return Err(CliError::argument_with(
                format!("多余的位置参数: {extra}"),
                serde_json::json!({ "argument": extra }),
            ));
        }
        Ok(())
    }
}

pub fn parse_u64_str(name: &str, value: &str) -> CliResult<u64> {
    value
        .parse::<u64>()
        .map_err(|_| CliError::argument(format!("参数 --{name} 不是有效的非负整数: {value}")))
}

pub fn parse_u32_arg(name: &str, value: &str) -> CliResult<u32> {
    let n = parse_u64_str(name, value)?;
    u32::try_from(n)
        .map_err(|_| CliError::argument(format!("参数 --{name} 超出 u32 范围: {value}")))
}

pub fn parse_f64_arg(name: &str, value: &str) -> CliResult<f64> {
    value
        .parse::<f64>()
        .map_err(|_| CliError::argument(format!("参数 --{name} 不是有效数字: {value}")))
}
