//! S3 验证：WASM 插件沙箱的能力清单、trap 隔离、燃料与内存上限、调用开销。
//!
//! 对应 ADR-0008：第三方插件跑 WASM，能力（fs/net/proc…）由宿主显式提供，默认拒绝。

use std::time::Instant;

use wasmtime::*;

fn check(name: &str, ok: bool, detail: impl AsRef<str>) -> bool {
    println!("CHECK {} {} {}", name, if ok { "PASS" } else { "FAIL" }, detail.as_ref());
    ok
}

fn main() {
    let mut pass = 0u32;
    let mut fail = 0u32;

    let mut config = Config::new();
    config.consume_fuel(true);
    let engine = Engine::new(&config).expect("engine");

    // 1. 允许的能力：宿主提供 chorus.fs_read，插件可调用并写回 guest memory
    let allowed_wat = r#"
        (module
          (import "chorus" "fs_read" (func $fs_read (param i32 i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "run") (result i32)
            (call $fs_read (i32.const 0) (i32.const 64))))
    "#;
    let allowed = Module::new(&engine, allowed_wat).expect("allowed module");

    let mut linker = Linker::new(&engine);
    linker
        .func_wrap(
            "chorus",
            "fs_read",
            |mut caller: Caller<'_, ()>, ptr: i32, _cap: i32| -> i32 {
                const DATA: &[u8] = b"chorus-capability-ok";
                let mem = caller
                    .get_export("memory")
                    .and_then(|e| e.into_memory())
                    .expect("memory export");
                mem.write(&mut caller, ptr as usize, DATA).expect("write guest memory");
                DATA.len() as i32
            },
        )
        .expect("func_wrap");

    let mut store = Store::new(&engine, ());
    store.set_fuel(10_000_000).expect("fuel");
    let inst = linker.instantiate(&mut store, &allowed).expect("instantiate allowed");
    let run = inst
        .get_typed_func::<(), i32>(&mut store, "run")
        .expect("typed func");
    let written = run.call(&mut store, ()).expect("call allowed");
    let ok_allowed = check(
        "capability.allowed_import_works",
        written == 20,
        format!("host wrote {written} bytes into guest memory"),
    );
    pass += ok_allowed as u32;
    fail += (!ok_allowed) as u32;

    // 2. 未授权能力：插件声明 net.fetch，宿主未提供 → 实例化失败
    let denied_wat = r#"
        (module
          (import "chorus" "net_fetch" (func $net (param i32) (result i32)))
          (func (export "run") (result i32) (call $net (i32.const 0))))
    "#;
    let denied = Module::new(&engine, denied_wat).expect("denied module");
    let mut store2 = Store::new(&engine, ());
    store2.set_fuel(1_000_000).ok();
    let err = linker.instantiate(&mut store2, &denied).err();
    let msg = err.as_ref().map(|e| e.to_string()).unwrap_or_default();
    let ok_denied = check(
        "capability.denied_import_rejected",
        msg.contains("unknown import") || msg.contains("net_fetch"),
        format!("{:?}", msg.lines().next().unwrap_or("")),
    );
    pass += ok_denied as u32;
    fail += (!ok_denied) as u32;

    // 3. trap 隔离：插件 panic/unreachable 不影响宿主，后续调用仍可用
    let trap_wat = r#"
        (module
          (func (export "boom") unreachable)
          (func (export "ok") (result i32) (i32.const 42)))
    "#;
    let trap_mod = Module::new(&engine, trap_wat).expect("trap module");
    let mut store3 = Store::new(&engine, ());
    store3.set_fuel(1_000_000).ok();
    let inst3 = linker.instantiate(&mut store3, &trap_mod).expect("instantiate trap");
    let boom = inst3.get_typed_func::<(), ()>(&mut store3, "boom").unwrap();
    let trap_err = boom.call(&mut store3, ()).err();
    let trap_code = trap_err.as_ref().and_then(|e| e.downcast_ref::<Trap>()).copied();
    let ok_fn = inst3.get_typed_func::<(), i32>(&mut store3, "ok").unwrap();
    let after_ok = matches!(ok_fn.call(&mut store3, ()), Ok(42));
    let ok_trap = check(
        "isolation.trap_caught",
        trap_code == Some(Trap::UnreachableCodeReached) && after_ok,
        format!("trap={trap_code:?} host_continues={after_ok}"),
    );
    pass += ok_trap as u32;
    fail += (!ok_trap) as u32;

    // 4. 燃料上限：死循环插件必须被掐断
    let spin_wat = r#"
        (module (func (export "spin") (loop br 0)))
    "#;
    let spin = Module::new(&engine, spin_wat).expect("spin module");
    let mut store4 = Store::new(&engine, ());
    store4.set_fuel(10_000).expect("fuel limit");
    let inst4 = linker.instantiate(&mut store4, &spin).expect("instantiate spin");
    let spin_fn = inst4.get_typed_func::<(), ()>(&mut store4, "spin").unwrap();
    let spin_err = spin_fn.call(&mut store4, ()).err();
    let spin_code = spin_err.as_ref().and_then(|e| e.downcast_ref::<Trap>()).copied();
    let ok_fuel = check(
        "limits.fuel_exhaustion",
        spin_code == Some(Trap::OutOfFuel),
        format!("trap={spin_code:?}"),
    );
    pass += ok_fuel as u32;
    fail += (!ok_fuel) as u32;

    // 5. 内存上限：超过 64 KiB 的插件内存被拒绝
    struct Data {
        limits: StoreLimits,
    }
    let mut store5 = Store::new(
        &engine,
        Data {
            limits: StoreLimitsBuilder::new().memory_size(64 * 1024).build(),
        },
    );
    store5.limiter(|d| &mut d.limits);
    store5.set_fuel(1_000_000).ok();
    let big_wat = r#"(module (memory 2) (func (export "nop")))"#;
    let big = Module::new(&engine, big_wat).expect("big memory module");
    let linker_data: Linker<Data> = Linker::new(&engine);
    let big_err = linker_data.instantiate(&mut store5, &big).err().map(|e| e.to_string()).unwrap_or_default();
    let ok_mem = check(
        "limits.memory_cap",
        big_err.to_lowercase().contains("memory") && big_err.to_lowercase().contains("limit"),
        format!("{:?}", big_err.lines().next().unwrap_or("")),
    );
    pass += ok_mem as u32;
    fail += (!ok_mem) as u32;

    // 6. 调用开销：10k 次跨边界调用
    let mut store6 = Store::new(&engine, ());
    store6.set_fuel(100_000_000).ok();
    let inst6 = linker.instantiate(&mut store6, &allowed).expect("instantiate bench");
    let run6 = inst6.get_typed_func::<(), i32>(&mut store6, "run").unwrap();
    let t0 = Instant::now();
    let mut sink = 0i32;
    for _ in 0..10_000 {
        sink = sink.wrapping_add(run6.call(&mut store6, ()).expect("bench call"));
    }
    let elapsed = t0.elapsed();
    let ok_bench = check(
        "perf.call_overhead_10k",
        elapsed.as_millis() < 500 && sink != 0,
        format!("10k calls in {:?} ({:.2} µs/call)", elapsed, elapsed.as_secs_f64() * 1e6 / 10_000.0),
    );
    pass += ok_bench as u32;
    fail += (!ok_bench) as u32;

    println!("SUMMARY pass={pass} fail={fail}");
    if fail > 0 {
        std::process::exit(1);
    }
}
