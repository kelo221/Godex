//! Services Host always runs under Bun. An explicit `ZCODE_GPUI_SERVICES_BUNDLE`
//! selects a built bundle. Otherwise prefer the checkout's source entry.
//!
//! The installed ZCode Desktop app is never launched; only its Built-in
//! Provider release file may be read.
use crate::backend::launcher::{
    BackendLaunch, common_backend_envs, find_bun, find_installed_bundle,
};
use crate::shared::isolation::IsolatedSettings;
use std::path::{Path, PathBuf};

#[cfg(test)]
pub(crate) fn resolve(isolated: &IsolatedSettings) -> Result<BackendLaunch, String> {
    resolve_mode(Some(isolated))
}

pub(crate) fn resolve_mode(isolated: Option<&IsolatedSettings>) -> Result<BackendLaunch, String> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    let bundle = std::env::var_os("ZCODE_GPUI_SERVICES_BUNDLE").map(PathBuf::from);
    let mut launch = resolve_launch(source, bundle)?;
    if let Some(isolated) = isolated {
        isolated.apply_child_environment(&mut launch.envs);
    }
    let mode = if isolated.is_some() {
        "disposable Settings mode"
    } else {
        "local management"
    };
    launch.describe = format!("{} ({mode})", launch.describe);
    Ok(launch)
}

fn resolve_launch(start: &Path, bundle: Option<PathBuf>) -> Result<BackendLaunch, String> {
    // 旧的运行时覆盖会绕过 Bun 并启动已安装的桌面程序。现在仅允许覆盖入口文件。
    let bun = find_bun().ok_or("Services runtime is unavailable: install Bun")?;
    let source = bundle.is_none().then(|| source_entry(start)).flatten();
    let mut envs = common_backend_envs();
    let (entry, description) = if let Some(script) = source {
        if std::env::var_os("ZCODE_BUILTIN_PROVIDER_CONFIG_FILE").is_none()
            && let Some(config) = installed_builtin_provider_config()
        {
            envs.push((
                "ZCODE_BUILTIN_PROVIDER_CONFIG_FILE".into(),
                config.to_string_lossy().into_owned(),
            ));
        }
        (script, "Services Host via Bun + branch source")
    } else {
        let bundle = bundle
            .or_else(|| repository_bundle(start))
            .filter(|path| path.is_file())
            .ok_or("Services Host is unavailable: run bun install or provide a server bundle")?;
        (bundle, "Services Host via Bun + built bundle")
    };
    Ok(BackendLaunch {
        program: bun.to_string_lossy().into_owned(),
        args: vec![entry.to_string_lossy().into_owned()],
        envs,
        describe: description.into(),
    })
}

fn source_entry(start: &Path) -> Option<PathBuf> {
    let root = start.ancestors().find(|root| {
        root.join("packages/server/src/entry-stdio.ts").is_file()
            && root
                .join("node_modules/@zcode/shared/package.json")
                .is_file()
    })?;
    let script = root.join("apps/zcode-gpui/scripts/services_host.ts");
    script.is_file().then_some(script)
}

/// The installed Desktop's production Built-in Provider release, so the shared
/// materialized copy matches what Desktop itself writes.
fn installed_builtin_provider_config() -> Option<PathBuf> {
    let (_, cjs) = find_installed_bundle()?;
    let resources = cjs.parent()?.parent()?;
    [
        resources.join("config/provider/zcode-builtin.json"),
        resources.join("glm/provider/zcode-builtin.json"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

fn repository_bundle(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|root| root.join("packages/server/dist/remote/zcode-server.cjs"))
        .find(|candidate| candidate.is_file())
}

#[test]
fn source_and_bundle_entries_use_only_bun() {
    let checkout = tempfile::tempdir().unwrap();
    let root = checkout.path();
    let source = root.join("apps/zcode-gpui/scripts/services_host.ts");
    let bundle = root.join("packages/server/dist/remote/zcode-server.cjs");
    let entry = root.join("packages/server/src/entry-stdio.ts");
    let shared = root.join("node_modules/@zcode/shared/package.json");
    let runtime = find_bun().expect("Services RPC tests require Bun");
    for path in [&source, &bundle, &entry, &shared] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }
    let check = |override_path, expected: &Path| {
        let launch = resolve_launch(root, override_path).unwrap();
        assert_eq!(Path::new(&launch.program), runtime);
        assert_eq!(launch.args, [expected.to_string_lossy()]);
        assert!(
            !launch
                .envs
                .iter()
                .any(|(key, _)| key == "ELECTRON_RUN_AS_NODE")
        );
    };
    check(None, &source);
    check(Some(bundle.clone()), &bundle);
    assert!(resolve_launch(root, Some(root.join("missing.cjs"))).is_err());
    std::fs::remove_file(source).unwrap();
    check(None, &bundle);
}
