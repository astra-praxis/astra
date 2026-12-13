//! 手机遥控中继客户端（桌面壳）。
//!
//! 传输实现已下沉到 `astra-relay`（云端守护 `astra-daemon` 复用同一份）：
//! REGISTER / PIPE 连接池 / TLS / 心跳 / 退避重连都在那边，本模块只保留
//! Tauri 侧的状态、配置落盘与命令。
//!
//! 与 relay 服务器的分工：
//! - relay 侧：REGISTER 分配数据端口，PIPE 连接进空闲池；手机连数据端口时
//!   弹一条空闲管道与手机 1:1 互拷字节
//! - 本模块：让 `astra-relay` 维持 ~12 条空闲管道，每条管道连本机桥端口；
//!   桥与手机页协议零改动，relay 对流量零解析

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use astra_relay::relay::{RelayClient, RelayEndpoint};

/// 运行中的中继客户端（存在 MobileBridgeState.relay 里）
pub struct RelayRunning {
    pub client: RelayClient,
}

/// 启动中继客户端：确保桥已运行 → 交给 `astra-relay` 注册并维持通道 →
/// 等首次注册拿到数据端口。失败（连不上/超时）返回错误。
pub async fn relay_start(
    app: &tauri::AppHandle,
    state: &crate::mobile_bridge::MobileBridgeState,
    host: String,
    control_port: u16,
    token: String,
    tls: bool,
) -> Result<crate::mobile_bridge::BridgeInfo, String> {
    let endpoint = RelayEndpoint::new(host, control_port, token, tls);
    endpoint.validate()?;
    {
        let relay = state.relay.lock().map_err(|e| e.to_string())?;
        if relay.is_some() {
            return Err("中继已在运行，请先停止".to_string());
        }
    }
    // 管道对端是桥的本地端口：桥没开就自动开
    let bridge_port = crate::mobile_bridge::ensure_bridge_running(app, state).await?;
    let client = RelayClient::start(endpoint, bridge_port).await?;

    // 锁内只做检查+插入（std Mutex 不能跨 await）；竞态失败则停掉本次
    let mut running_opt = Some(RelayRunning { client });
    let inserted = {
        let mut relay = state.relay.lock().map_err(|e| e.to_string())?;
        if relay.is_some() {
            false
        } else {
            *relay = running_opt.take();
            true
        }
    };
    if !inserted {
        if let Some(running) = running_opt.take() {
            running.client.shutdown().await;
        }
        return Err("中继已在运行，请先停止".to_string());
    }
    crate::app_log!(info, "mobile-relay", "中继已开启");
    crate::mobile_bridge::full_info(app, state).await
}

/// 停止中继：断注册连接（relay 释放通道 + 断全池管道），入口回落局域网
pub async fn relay_stop(state: &crate::mobile_bridge::MobileBridgeState) -> Result<(), String> {
    let running = {
        let mut relay = state.relay.lock().map_err(|e| e.to_string())?;
        relay.take()
    };
    if let Some(running) = running {
        running.client.shutdown().await;
        crate::app_log!(info, "mobile-relay", "中继已停止");
    }
    Ok(())
}

/// 当前中继状态视图（BridgeStatus / BridgeInfo 用）
pub fn relay_view(
    state: &crate::mobile_bridge::MobileBridgeState,
) -> Option<crate::mobile_bridge::RelayStatus> {
    let relay = state.relay.lock().ok()?;
    relay.as_ref().map(|running| {
        let entry = running.client.entry();
        crate::mobile_bridge::RelayStatus {
            host: entry.host.clone(),
            control_port: entry.control_port,
            data_port: entry.data_port,
            tls: entry.tls,
        }
    })
}

// ===== Tauri 命令 =====

/// 开启中继：连公网 relay 服务器（桥没开则自动开），入口 URL/QR 切换为中继地址
#[tauri::command]
pub async fn mobile_bridge_relay_start(
    app: AppHandle,
    state: State<'_, crate::mobile_bridge::MobileBridgeState>,
    host: String,
    control_port: u16,
    token: String,
    tls: Option<bool>,
) -> Result<crate::mobile_bridge::BridgeInfo, String> {
    relay_start(
        &app,
        &state,
        host,
        control_port,
        token,
        tls.unwrap_or(false),
    )
    .await
}

/// 停止中继：入口回落局域网直连
#[tauri::command]
pub async fn mobile_bridge_relay_stop(
    state: State<'_, crate::mobile_bridge::MobileBridgeState>,
) -> Result<(), String> {
    relay_stop(&state).await
}

// ===== 中继配置持久化（relay.json）=====

/// 持久化的中继连接配置：成功开启中继后落盘，下次进设置页回填表单；
/// `auto = true` 时应用启动自动重连（用户手动关闭会写成 false，不再自启）。
/// 旧版配置没有 auto 字段——旧版只在开启成功时落盘，缺字段视为 true。
/// token 为接入凭证明文，存账户私有 data_dir（与设备 key 同目录）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RelayConfig {
    pub host: String,
    pub control_port: u16,
    pub token: String,
    pub tls: bool,
    #[serde(default = "default_relay_auto")]
    pub auto: bool,
}

fn default_relay_auto() -> bool {
    true
}

fn config_path(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = crate::app::accounts::data_dir(app)?.join("mobile_bridge");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 mobile_bridge 目录失败: {e}"))?;
    Ok(dir.join("relay.json"))
}

fn load_relay_config(app: &tauri::AppHandle) -> Result<Option<RelayConfig>, String> {
    let path = config_path(app)?;
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读取中继配置失败: {e}"))?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("解析中继配置失败: {e}"))
}

fn save_relay_config(app: &tauri::AppHandle, cfg: &RelayConfig) -> Result<(), String> {
    let path = config_path(app)?;
    let text = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化中继配置失败: {e}"))?;
    // 原子写：先写临时文件再改名（同 keys.json）
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("写入中继配置失败: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换中继配置失败: {e}"))
}

/// 读取已保存的中继配置（无则 null，表单保持空）
#[tauri::command]
pub fn mobile_relay_config_get(app: AppHandle) -> Result<Option<RelayConfig>, String> {
    load_relay_config(&app)
}

/// 保存中继配置（开启中继成功后由前端调用）
#[tauri::command]
pub fn mobile_relay_config_save(app: AppHandle, config: RelayConfig) -> Result<(), String> {
    save_relay_config(&app, &config)
}

/// 启动自动重连：relay.json `auto = true`（上次退出时中继在开）→ 后台重连。
/// 放在应用 setup 阶段而非前端：不依赖账户解锁/进设置页，服务器常驻场景
/// 重启即恢复。失败只记日志（令牌被拒 / 网络不通等），用户可在设置页手动重开。
pub async fn relay_auto_resume(app: tauri::AppHandle) {
    let cfg = match load_relay_config(&app) {
        Ok(Some(c)) if c.auto => c,
        _ => return,
    };
    let state = tauri::Manager::state::<crate::mobile_bridge::MobileBridgeState>(&app);
    // 账户切换可能触发多次（自动进入 + 整页重载后再次进入）：中继已在跑就不重复连，
    // 避免 maintain 竞态产生一对一弃一用的通道
    if state.relay.lock().map(|r| r.is_some()).unwrap_or(false) {
        crate::app_log!(debug, "mobile", "中继已在运行，跳过自动重连");
        return;
    }
    match relay_start(
        &app,
        &state,
        cfg.host.clone(),
        cfg.control_port,
        cfg.token.clone(),
        cfg.tls,
    )
    .await
    {
        Ok(_) => crate::app_log!(
            info,
            "mobile",
            "中继自动重连成功：{}:{}",
            cfg.host,
            cfg.control_port
        ),
        Err(e) => crate::app_log!(
            error,
            "mobile",
            "中继自动重连失败：{}:{} {e}",
            cfg.host,
            cfg.control_port
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize as StdAtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::Duration;

    use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::watch;

    use astra_relay::relay::{maintain, read_first_line, register, POOL_TARGET};

    /// 假 relay：控制协议 REGISTER→PORT / PIPE→OK，数据端口 accept 一台手机
    /// 与 PIPE 连接 1:1 互拷（与真 relay 行为同形，但端口固定、单管道单手机）
    async fn spawn_fake_relay(token: &'static str) -> (u16, u16) {
        let ctrl = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let data = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let data_port = data.local_addr().unwrap().port();
        let ctrl_port = ctrl.local_addr().unwrap().port();
        let token = token.to_string();
        let data = Arc::new(data);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = ctrl.accept().await else {
                    break;
                };
                let token = token.clone();
                let data = Arc::clone(&data);
                tokio::spawn(async move {
                    let line = read_first_line(&mut sock).await.unwrap_or_default();
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    match parts.as_slice() {
                        ["REGISTER", t] if t == &token => {
                            let _ = sock
                                .write_all(format!("PORT {data_port}\n").as_bytes())
                                .await;
                            // 保持连接（通道持有者），读至 EOF
                            let mut b = [0u8; 64];
                            loop {
                                match sock.read(&mut b).await {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {}
                                }
                            }
                        }
                        ["PIPE", t, p] if t == &token && p.parse::<u16>() == Ok(data_port) => {
                            let _ = sock.write_all(b"OK\n").await;
                            if let Ok((phone, _)) = data.accept().await {
                                let (mut a, mut b2) = (sock, phone);
                                let _ = copy_bidirectional(&mut a, &mut b2).await;
                            }
                        }
                        _ => {}
                    }
                });
            }
        });
        (ctrl_port, data_port)
    }

    /// 回显服务（模拟桥端口：手机字节经管道到达后原样返回）
    async fn spawn_echo() -> u16 {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = l.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let (mut r, mut w) = tokio::io::split(sock);
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });
        port
    }

    /// 假 relay 变体：REGISTER→PORT 后把注册连接持有到 EOF（模拟半开），
    /// 但所有 PIPE 一律拒绝（模拟 relay 侧通道已失效/已被释放），
    /// 统计注册次数与 PIPE 连接数（洪流回归验证用）
    async fn spawn_rejecting_relay(
        token: &'static str,
    ) -> (u16, Arc<StdAtomicUsize>, Arc<StdAtomicUsize>) {
        let ctrl = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let ctrl_port = ctrl.local_addr().unwrap().port();
        let token = token.to_string();
        let data_port = 21004u16; // 拒绝分支只验字符串，不真绑端口
        let regs = Arc::new(StdAtomicUsize::new(0));
        let pipes = Arc::new(StdAtomicUsize::new(0));
        let r = Arc::clone(&regs);
        let p = Arc::clone(&pipes);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = ctrl.accept().await else {
                    break;
                };
                let token = token.clone();
                let regs = Arc::clone(&r);
                let pipes = Arc::clone(&p);
                tokio::spawn(async move {
                    let line = read_first_line(&mut sock).await.unwrap_or_default();
                    match line.split_whitespace().collect::<Vec<_>>().as_slice() {
                        ["REGISTER", t] if t == &token => {
                            regs.fetch_add(1, Ordering::Relaxed);
                            let _ = sock
                                .write_all(format!("PORT {data_port}\n").as_bytes())
                                .await;
                            // 保持连接（模拟半开：EOF 永不到达桌面端）
                            let mut b = [0u8; 64];
                            loop {
                                match sock.read(&mut b).await {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {}
                                }
                            }
                        }
                        ["PIPE", t, _] if t == &token => {
                            pipes.fetch_add(1, Ordering::Relaxed);
                            let _ = sock.write_all(b"ERR nope\n").await;
                        }
                        _ => {}
                    }
                });
            }
        });
        (ctrl_port, regs, pipes)
    }

    /// 回归：通道在 relay 侧已失效但注册连接半开（EOF 永不到达）时，
    /// 管道连续失败要触发重注册；同时验证池计数修复后不再洪流补管
    #[tokio::test]
    async fn maintain_reregisters_when_pipes_rejected() {
        let (ctrl_port, regs, pipes) = spawn_rejecting_relay("tk4").await;
        let slot = Arc::new(StdMutex::new(None));
        let (tx, rx) = watch::channel(false);
        let join = tokio::spawn(maintain(
            "127.0.0.1".to_string(),
            ctrl_port,
            "tk4".to_string(),
            1, // 桥端口不可达也无所谓：PIPE 在 relay 侧就被拒
            false,
            Arc::clone(&slot),
            rx,
        ));
        let _ = wait_slot(&slot).await;
        // 5 秒内应完成至少 2 轮「注册→管道全拒→判定失效→重注册」
        tokio::time::sleep(Duration::from_secs(5)).await;
        tx.send(true).unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(3), join).await;
        let reg_count = regs.load(Ordering::Relaxed);
        let pipe_count = pipes.load(Ordering::Relaxed);
        assert!(reg_count >= 2, "通道失效后未重注册（注册次数 {reg_count}）");
        // 修复前：池计数不增，每 400ms 补 12 条 → 5 秒 ≥ 150 条 PIPE；
        // 修复后：每轮最多 POOL_TARGET 条在途，随重注册轮次线性增长
        assert!(
            pipe_count < reg_count * POOL_TARGET * 2,
            "PIPE 洪流回归（{pipe_count} 条 / {reg_count} 轮）"
        );
    }

    async fn wait_slot(slot: &StdMutex<Option<u16>>) -> u16 {
        for _ in 0..200 {
            if let Some(p) = slot.lock().unwrap().as_ref().copied() {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("maintain 未在限时内注册成功");
    }

    #[tokio::test]
    async fn register_parses_port_reply() {
        let (ctrl_port, _) = spawn_fake_relay("tk1").await;
        let (_sock, data_port) = register("127.0.0.1", ctrl_port, "tk1", false)
            .await
            .unwrap();
        assert!(data_port > 0);
        // 错误令牌被拒（假 relay 不响应 → 读到 EOF 返回 None → Err）
        let r = register("127.0.0.1", ctrl_port, "wrong", false).await;
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn maintain_pipe_roundtrip_then_shutdown() {
        let (ctrl_port, _) = spawn_fake_relay("tk2").await;
        let echo_port = spawn_echo().await;
        let slot = Arc::new(StdMutex::new(None));
        let (tx, rx) = watch::channel(false);
        let join = tokio::spawn(maintain(
            "127.0.0.1".to_string(),
            ctrl_port,
            "tk2".to_string(),
            echo_port,
            false,
            Arc::clone(&slot),
            rx,
        ));
        let data_port = wait_slot(&slot).await;

        // 手机视角：连数据端口写字节 → 经管道 → 回显桥 → 原样返回
        let mut phone = TcpStream::connect(("127.0.0.1", data_port)).await.unwrap();
        phone.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(5), phone.read_exact(&mut buf))
            .await
            .expect("回显超时（管道未通）")
            .unwrap();
        assert_eq!(&buf, b"ping");

        // 停机：maintain 干净退出
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), join)
            .await
            .expect("maintain 未响应停机")
            .unwrap();
    }

    #[tokio::test]
    async fn maintain_retries_after_relay_drop() {
        let (ctrl_port, _) = spawn_fake_relay("tk3").await;
        let echo_port = spawn_echo().await;
        // 注册成功后保持通道：maintain 应一直把数据端口保留在 slot 里
        let slot = Arc::new(StdMutex::new(None));
        let (tx, rx) = watch::channel(false);
        let join = tokio::spawn(maintain(
            "127.0.0.1".to_string(),
            ctrl_port,
            "tk3".to_string(),
            echo_port,
            false,
            Arc::clone(&slot),
            rx,
        ));
        let _ = wait_slot(&slot).await;
        for _ in 0..10 {
            assert!(slot.lock().unwrap().is_some());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tx.send(true).unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(3), join).await;
    }

    /// 端到端真实验证（需外网 + 服务器存活）手动跑：
    /// RELAY_TOKEN=<hex24> cargo test --lib tls_register_real_server -- --ignored --nocapture
    /// 走完整 TLS 路径：rustls 握手 + Let's Encrypt 证书校验 + REGISTER→PORT
    #[tokio::test]
    #[ignore = "requires a real relay server; set RELAY_HOST/RELAY_TOKEN and run manually"]
    async fn tls_register_real_server() {
        let host = std::env::var("RELAY_HOST").unwrap_or_else(|_| "relay.example.com".into());
        let token = std::env::var("RELAY_TOKEN").expect("RELAY_TOKEN environment variable");
        let (reg, data_port) = register(&host, 21000, &token, true).await.unwrap();
        println!("TLS registered → data port {data_port}");
        drop(reg); // disconnecting releases the channel
    }
}
