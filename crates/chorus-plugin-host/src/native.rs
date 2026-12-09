//! Native 插件注册表：编译进发行版、受信、全权限。

use std::collections::HashMap;

use serde_json::Value;

use crate::{Capability, PluginError};

/// 官方 native 插件契约。
pub trait NativePlugin: Send + Sync {
    /// 稳定 id，需与清单一致。
    fn id(&self) -> &str;
    /// 声明能力（用于 UI 展示与审计）。
    fn capabilities(&self) -> Vec<Capability> {
        Vec::new()
    }
    /// 处理一次调用（action + JSON 参数 → JSON 结果）。
    fn call(&self, action: &str, args: &Value) -> Result<Value, PluginError>;
}

/// native 插件注册表。
#[derive(Default)]
pub struct NativeRegistry {
    plugins: HashMap<String, Box<dyn NativePlugin>>,
}

impl NativeRegistry {
    /// 新建空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册插件；重复 id 直接报错。
    pub fn register(&mut self, plugin: Box<dyn NativePlugin>) -> Result<(), PluginError> {
        let id = plugin.id().to_string();
        if self.plugins.contains_key(&id) {
            return Err(PluginError::Manifest(format!("duplicate plugin id: {id}")));
        }
        self.plugins.insert(id, plugin);
        Ok(())
    }

    /// 调用插件。
    pub fn call(&self, id: &str, action: &str, args: &Value) -> Result<Value, PluginError> {
        let plugin = self
            .plugins
            .get(id)
            .ok_or_else(|| PluginError::NotFound(id.to_string()))?;
        plugin.call(action, args)
    }

    /// 已注册 id（排序）。
    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.plugins.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// 插件声明能力。
    pub fn capabilities(&self, id: &str) -> Option<Vec<Capability>> {
        self.plugins.get(id).map(|p| p.capabilities())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Echo;

    impl NativePlugin for Echo {
        fn id(&self) -> &str {
            "acme.echo"
        }
        fn capabilities(&self) -> Vec<Capability> {
            vec![Capability::NotifyChannel]
        }
        fn call(&self, action: &str, args: &Value) -> Result<Value, PluginError> {
            if action == "echo" {
                Ok(args.clone())
            } else {
                Err(PluginError::Call(format!("unknown action: {action}")))
            }
        }
    }

    #[test]
    fn register_and_dispatch() {
        let mut registry = NativeRegistry::new();
        registry.register(Box::new(Echo)).expect("register");
        assert_eq!(registry.ids(), vec!["acme.echo".to_string()]);
        let out = registry
            .call("acme.echo", "echo", &json!({"hello": 1}))
            .expect("call");
        assert_eq!(out, json!({"hello": 1}));
        assert!(registry.call("acme.echo", "nope", &json!({})).is_err());
        assert!(registry.call("missing", "echo", &json!({})).is_err());
        assert_eq!(
            registry.capabilities("acme.echo"),
            Some(vec![Capability::NotifyChannel])
        );
    }

    #[test]
    fn rejects_duplicate_ids() {
        let mut registry = NativeRegistry::new();
        registry.register(Box::new(Echo)).expect("first");
        assert!(registry.register(Box::new(Echo)).is_err());
    }
}
