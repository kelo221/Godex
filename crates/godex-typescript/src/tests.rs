use crate::transpile;

#[test]
fn erases_types_without_rewriting_host_apis_or_top_level_await() {
    let output = transpile(
        r#"
        interface Result { value: string }
        const key: string = "entry";
        const prior = load(key) as Result | null;
        const response: Result = await tools.Read({ path: prior?.value ?? key });
        store(key, response satisfies Result);
        text(response.value!);
    "#,
    )
    .unwrap();
    for expected in [
        "load(key)",
        "await tools.Read(",
        "store(key, response)",
        "text(response.value)",
    ] {
        assert!(output.contains(expected), "{output}");
    }
    for excluded in [
        "Result",
        ": string",
        "import",
        "export",
        "require(",
        "babelHelpers",
    ] {
        assert!(!output.contains(excluded), "{output}");
    }
}

#[test]
fn rejects_module_syntax_before_type_erasure_and_never_echoes_a_diagnostic() {
    for source in [
        "import 'private_path'",
        "import type { Foo } from 'private_path'",
        "import foo = require('private_path')",
        "type Foo = import('private_path').Foo",
        "const f = () => import('private_path')",
        "const f = require('private_path')",
        "text(import.meta.private_path)",
        "export const private_path = 1",
        "export type private_path = string",
        "const private_path: = ",
        "const private_path = 1; const private_path = 2;",
        "@private_path class Example {}",
    ] {
        let error = transpile(source).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(!error.to_string().contains("private_path"));
    }
}

#[test]
fn leaves_module_words_in_data_alone() {
    assert!(transpile("text('import foo'); tools.export();").is_ok());
}

#[test]
fn limits_source_by_utf8_bytes_before_parsing() {
    let source = format!("//{}", "é".repeat(crate::MAX_SOURCE_BYTES / 2 - 1));
    assert!(transpile(&source).is_ok());
    assert_eq!(
        transpile(&(source + "!")).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
}
