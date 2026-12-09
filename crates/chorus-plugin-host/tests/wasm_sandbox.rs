//! WASM 沙箱端到端：能力注入、默认拒绝、trap / 燃料 / 内存上限。

use chorus_plugin_host::{Manifest, PluginError, WasmLimits, WasmPlugin};

fn manifest(caps: &str) -> Manifest {
    Manifest::parse(&format!(
        r#"{{"id":"acme.test","name":"Test","version":"0.1.0","kind":"wasm","capabilities":[{caps}]}}"#
    ))
    .expect("manifest")
}

const NET_WAT: &str = r#"
(module
  (import "chorus:net" "fetch" (func $fetch (param i32) (result i32)))
  (func (export "run") (result i32) (call $fetch (i32.const 0))))
"#;

#[test]
fn declared_capability_is_injected() {
    let m = manifest(r#"{"type":"net","hosts":["api.acme.dev"]}"#);
    let mut plugin = WasmPlugin::load(m, NET_WAT, WasmLimits::default()).expect("load");
    assert_eq!(plugin.run().expect("run"), 200);
}

#[test]
fn undeclared_capability_is_denied() {
    let m = manifest("");
    let mut plugin = WasmPlugin::load(m, NET_WAT, WasmLimits::default()).expect("load");
    match plugin.run() {
        Err(PluginError::Denied(msg)) => assert!(msg.contains("chorus:net")),
        other => panic!("应被拒绝，实际: {other:?}"),
    }
}

#[test]
fn proc_spawn_requires_its_own_capability() {
    let m = manifest(r#"{"type":"net","hosts":["api.acme.dev"]}"#);
    let wat = r#"
    (module
      (import "chorus:proc" "spawn" (func $spawn (param i32) (result i32)))
      (func (export "run") (result i32) (call $spawn (i32.const 0))))
    "#;
    let mut plugin = WasmPlugin::load(m, wat, WasmLimits::default()).expect("load");
    assert!(matches!(plugin.run(), Err(PluginError::Denied(_))));
}

#[test]
fn trap_is_contained() {
    let wat = r#"(module (func (export "run") (result i32) unreachable))"#;
    let mut plugin = WasmPlugin::load(manifest(""), wat, WasmLimits::default()).expect("load");
    let err = plugin.run().expect_err("trap");
    let text = format!("{err:?}");
    assert!(text.contains("UnreachableCodeReached") || err.to_string().contains("trap"));
}

#[test]
fn fuel_exhaustion_is_stopped() {
    let wat = r#"(module (func (export "run") (result i32) (loop br 0) (i32.const 0)))"#;
    let limits = WasmLimits {
        fuel: 10_000,
        ..WasmLimits::default()
    };
    let mut plugin = WasmPlugin::load(manifest(""), wat, limits).expect("load");
    let err = plugin.run().expect_err("fuel");
    assert!(format!("{err:?}").contains("OutOfFuel"));
}

#[test]
fn memory_limit_rejects_oversized_guest() {
    // 1 page = 64 KiB；插件声明 2 页
    let wat = r#"(module (memory 2) (func (export "run") (result i32) (i32.const 0)))"#;
    let limits = WasmLimits {
        memory_bytes: 64 * 1024,
        ..WasmLimits::default()
    };
    let mut plugin = WasmPlugin::load(manifest(""), wat, limits).expect("load");
    assert!(matches!(plugin.run(), Err(PluginError::Wasm(_))));
}

#[test]
fn fs_read_writes_into_guest_memory() {
    let m = manifest(r#"{"type":"fs-read","paths":["/tmp/ws"]}"#);
    let wat = r#"
    (module
      (import "chorus:fs" "read" (func $read (param i32 i32) (result i32)))
      (memory (export "memory") 1)
      (func (export "run") (result i32) (call $read (i32.const 0) (i32.const 32))))
    "#;
    let mut plugin = WasmPlugin::load(m, wat, WasmLimits::default()).expect("load");
    assert!(plugin.run().expect("run") > 0);
}

#[test]
fn native_kind_cannot_be_loaded_as_wasm() {
    let m = Manifest::parse(r#"{"id":"acme.native","name":"N","version":"1","kind":"native"}"#)
        .expect("manifest");
    assert!(matches!(
        WasmPlugin::load(m, "(module)", WasmLimits::default()),
        Err(PluginError::KindMismatch { .. })
    ));
}
