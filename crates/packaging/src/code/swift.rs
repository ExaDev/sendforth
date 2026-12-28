//! Writes Swift, as far as a package manifest goes: calls, lists and plain values.

use super::{Expression, Page, quoted};
use anyhow::{Result, bail};
use std::collections::BTreeSet;

/// A manifest for this version of Swift's tools, which gives `name` the value.
///
/// # Errors
///
/// Fails when the value holds something that a manifest has no use for.
pub fn manifest(tools: &str, name: &str, value: &Expression) -> Result<String> {
    let mut modules = BTreeSet::new();
    let mut body = Page::new("    ");
    let value = write(&body, &mut modules, value)?;
    body.line(format!("let {name} = {value}"));
    let mut page = Page::new("    ");
    // The tools read this line first, and only here.
    page.line(format!("// swift-tools-version:{tools}"));
    page.line("");
    modules.iter().for_each(|module| page.line(format!("import {module}")));
    page.line("");
    Ok(page.text + &body.text)
}

fn write(page: &Page, modules: &mut BTreeSet<&'static str>, value: &Expression) -> Result<String> {
    Ok(match value {
        Expression::Text(value) => quoted(value),
        Expression::Symbol(value) => format!(".{value}"),
        Expression::Number(value) => value.to_string(),
        Expression::Flag(value) => value.to_string(),
        Expression::Name(name) => name.clone(),
        Expression::From(module, name) => {
            modules.insert(module);
            (*name).to_owned()
        }
        Expression::Named(name, value) => format!("{name}: {}", write(page, modules, value)?),
        Expression::Call(function, values) => {
            let function = write(page, modules, function)?;
            sequence(page, modules, &format!("{function}("), values, ")")?
        }
        Expression::List(_, values) => sequence(page, modules, "[", values, "]")?,
        other => bail!("a Swift manifest has no use for {other:?}"),
    })
}

/// Writes values between brackets: each on a line of its own when one of them holds a call, and all on one line otherwise.
fn sequence(page: &Page, modules: &mut BTreeSet<&'static str>, opening: &str, values: &[Expression], closing: &str) -> Result<String> {
    let long = values.iter().any(holds_call);
    let inner = Page { text: String::new(), depth: page.depth + usize::from(long), indent: page.indent };
    let written = values.iter().map(|value| write(&inner, modules, value)).collect::<Result<Vec<_>>>()?;
    if !long {
        return Ok(format!("{opening}{}{closing}", written.join(", ")));
    }
    Ok(page.aside(|page| {
        page.line(opening);
        page.within(|page| page.line(written.join(&format!(",\n{}", page.indent.repeat(page.depth)))));
        page.line(closing);
    }))
}

fn holds_call(value: &Expression) -> bool {
    match value {
        Expression::Call(..) => true,
        Expression::Named(_, value) => holds_call(value),
        Expression::List(_, values) => values.iter().any(holds_call),
        _ => false,
    }
}
