//! WASM 插件宿主：按能力清单注入 import，默认拒绝；带燃料与内存上限。

use wasmtime::{
    Caller, Config, Engine, Instance, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Trap,
};

use crate::{Manifest, PluginError, PluginKind};

/// 资源上限。
#[derive(Debug, Clone, Copy)]
pub struct WasmLimits {
    /// 燃料（指令预算）。
    pub fuel: u64,
    /// guest 内存上限（字节）。
    pub memory_bytes: usize,
}

impl Default for WasmLimits {
    fn default() -> Self {
        Self {
            fuel: 10_000_000,
            memory_bytes: 64 * 1024 * 1024,
        }
    }
}

struct StoreData {
    limits: StoreLimits,
}

/// 一个已加载的 WASM 插件。
pub struct WasmPlugin {
    engine: Engine,
    module: Module,
    linker: Linker<StoreData>,
    manifest: Manifest,
    limits: WasmLimits,
    instance: Option<Instance>,
}

impl WasmPlugin {
    /// 加载插件：清单必须是 wasm 类型；只注入清单声明且宿主实现的能力。
    pub fn load(
        manifest: Manifest,
        wasm: impl AsRef<[u8]>,
        limits: WasmLimits,
    ) -> Result<Self, PluginError> {
        if manifest.kind != PluginKind::Wasm {
            return Err(PluginError::KindMismatch {
                expected: "wasm",
                actual: manifest.kind,
            });
        }
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|e| PluginError::Wasm(e.to_string()))?;
        let module =
            Module::new(&engine, wasm.as_ref()).map_err(|e| PluginError::Wasm(e.to_string()))?;
        let linker = build_linker(&engine, &manifest)?;
        Ok(Self {
            engine,
            module,
            linker,
            manifest,
            limits,
            instance: None,
        })
    }

    /// 清单。
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// 执行导出的 `run() -> i32`。
    pub fn run(&mut self) -> Result<i32, PluginError> {
        let mut store = Store::new(
            &self.engine,
            StoreData {
                limits: StoreLimitsBuilder::new()
                    .memory_size(self.limits.memory_bytes)
                    .build(),
            },
        );
        store.limiter(|data| &mut data.limits);
        store
            .set_fuel(self.limits.fuel)
            .map_err(|e| PluginError::Wasm(e.to_string()))?;

        let instance = match &self.instance {
            Some(instance) => {
                // 复用前先确认 store 是否仍有效（简单起见每次都重新实例化）
                let _ = instance;
                self.linker
                    .instantiate(&mut store, &self.module)
                    .map_err(map_instantiate_error)?
            }
            None => self
                .linker
                .instantiate(&mut store, &self.module)
                .map_err(map_instantiate_error)?,
        };
        let run = instance
            .get_typed_func::<(), i32>(&mut store, "run")
            .map_err(|e| PluginError::Wasm(e.to_string()))?;
        run.call(&mut store, ())
            .map_err(|e| map_call_error("run", e))
    }
}

fn map_instantiate_error(err: wasmtime::Error) -> PluginError {
    let msg = err.to_string();
    if msg.contains("unknown import") || msg.contains("has not been defined") {
        PluginError::Denied(msg)
    } else {
        PluginError::Wasm(msg)
    }
}

fn map_call_error(what: &str, err: wasmtime::Error) -> PluginError {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        PluginError::Call(format!("{what} trapped: {trap:?}"))
    } else {
        PluginError::Call(format!("{what} failed: {err}"))
    }
}

fn build_linker(engine: &Engine, manifest: &Manifest) -> Result<Linker<StoreData>, PluginError> {
    let mut linker = Linker::new(engine);
    if manifest.has("net") {
        linker
            .func_wrap(
                "chorus:net",
                "fetch",
                |_caller: Caller<'_, StoreData>, url_ptr: i32| -> i32 {
                    // 真实实现会在校验 hosts 白名单后发请求；MVP 返回固定状态码
                    let _ = url_ptr;
                    200
                },
            )
            .map_err(|e| PluginError::Wasm(e.to_string()))?;
    }
    if manifest.has("fs-read") {
        linker
            .func_wrap(
                "chorus:fs",
                "read",
                |mut caller: Caller<'_, StoreData>, ptr: i32, cap: i32| -> i32 {
                    const DATA: &[u8] = b"chorus-fs-ok";
                    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return -1;
                    };
                    let len = DATA.len().min(cap.max(0) as usize);
                    if memory
                        .write(&mut caller, ptr as usize, &DATA[..len])
                        .is_err()
                    {
                        return -1;
                    }
                    len as i32
                },
            )
            .map_err(|e| PluginError::Wasm(e.to_string()))?;
    }
    if manifest.has("proc-spawn") {
        linker
            .func_wrap(
                "chorus:proc",
                "spawn",
                |_caller: Caller<'_, StoreData>, _ptr: i32| -> i32 { 1 },
            )
            .map_err(|e| PluginError::Wasm(e.to_string()))?;
    }
    Ok(linker)
}
