//! TypeScript snippets for the Godex Code Mode host.

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_codegen::{Codegen, CodegenOptions, CommentOptions};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use std::{io, path::Path};

const MAX_SOURCE_BYTES: usize = 64 * 1024;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn module_syntax(kind: AstKind<'_>) -> bool {
    kind.is_module_declaration()
        || matches!(
            kind,
            AstKind::TSImportEqualsDeclaration(_)
                | AstKind::TSImportType(_)
                | AstKind::ImportExpression(_)
                | AstKind::ImportMeta(_)
                | AstKind::TSExternalModuleDeclaration(_)
        )
        || matches!(kind, AstKind::CallExpression(call) if call.callee.is_specific_id("require"))
}

/// Compile one in-memory cell for execution by the host. This checks syntax
/// and early errors, without type checking, resolving modules or executing code.
/// Diagnostics can contain source text and must stay inside the compiler.
pub fn transpile(source: &str) -> io::Result<String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(invalid("Code Mode input exceeds 64 KiB"));
    }

    // Module parsing allows top-level await. Inspect syntax before type erasure
    // so even unused imports and type-only references are rejected.
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts().with_module(true)).parse();
    if !parsed.diagnostics.is_empty() || parsed.program.hashbang.is_some() {
        return Err(invalid("Invalid TypeScript cell"));
    }
    let mut program = parsed.program;
    let checked = SemanticBuilder::new_compiler()
        .with_build_nodes(true)
        .with_enum_eval(true)
        .build(&program);
    if !checked.diagnostics.is_empty() {
        return Err(invalid("Invalid TypeScript cell"));
    }
    for node in checked.semantic.nodes().iter() {
        if module_syntax(node.kind()) {
            return Err(invalid("Code Mode cells cannot import or export modules"));
        }
        if matches!(node.kind(), AstKind::Decorator(_)) {
            return Err(invalid("Code Mode cells do not support decorators"));
        }
    }

    // Keep modern JavaScript and all host globals intact. Oxc's default
    // module helper loader inserts imports if a transform needs runtime support.
    let transformed = Transformer::new(
        &allocator,
        Path::new("cell.ts"),
        &TransformOptions::default(),
    )
    .build_with_scoping(checked.semantic.into_scoping(), &mut program);
    if !transformed.diagnostics.is_empty()
        || program
            .body
            .iter()
            .any(|statement| statement.is_module_declaration())
    {
        return Err(invalid("Unsupported TypeScript in Code Mode cell"));
    }

    let options = CodegenOptions {
        comments: CommentOptions::disabled(),
        ..Default::default()
    };
    Ok(Codegen::new().with_options(options).build(&program).code)
}

#[cfg(test)]
mod tests;
