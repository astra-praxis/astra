//! 密钥实现的薄兼容层。
//!
//! `.astra-kek` + `secrets.json`（XChaCha20-Poly1305）已经下沉到
//! `astra-config::secret`，桌面端、CLI 与云端 daemon 共用同一份实现。
//! 本模块只保留原有调用签名，避免宿主代码大范围改动。

pub(crate) use agent_core::astra_config::secret::{
    decrypt_envelope, delete_secret, encrypt_to_envelope, machine_kek, resolve_key_ref,
    seed_kek_from, set_secret,
};
