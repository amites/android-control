//! `android-control status` and `android-control notify-test`.

use std::path::Path;
use std::time::Duration;

use anyhow::bail;

use crate::client::snapshot;

pub(crate) async fn status(socket: &Path) -> anyhow::Result<()> {
    let s = snapshot(socket).await?;
    println!("{}", actl_l10n::trf!("状态      {}", "State     {}", s.state.describe()));
    if let Some(d) = &s.device {
        println!("{}", actl_l10n::trf!("手机      {}", "Phone     {}", phone_line(d)));
    }
    if let Some(g) = &s.display {
        println!(
            "{}",
            actl_l10n::trf!(
                "屏幕      {} × {} 点，旋转 {}°",
                "Display   {} × {} points, rotated {}°",
                g.width.round(),
                g.height.round(),
                g.rotation
            )
        );
    }
    let current = s.device.as_ref().map(|d| d.serial.as_str());
    let others: Vec<String> = s
        .devices
        .iter()
        .filter(|d| Some(d.serial.as_str()) != current)
        .map(|d| {
            let label = actl_daemon::core::device_label(d);
            match s.elsewhere.get(&d.serial) {
                Some(e) => actl_l10n::trf!("{label}（{}）", "{label} ({})", e.describe()),
                None => label,
            }
        })
        .collect();
    if !others.is_empty() {
        let others = others.join(actl_l10n::tr!("、", ", "));
        // pinned by ANDROID_SERIAL (a named instance always is), or every other device another instance's (or registered
        // to one): select can't switch to any of them
        // nor when the registry can't be read (select refuses every device then)
        let free = !s.no_switch
            && s.devices.iter().any(|d| Some(d.serial.as_str()) != current && !s.elsewhere.contains_key(&d.serial));
        let line = if s.pinned_by_env || !free {
            actl_l10n::trf!(
                "另外接着  {others}（android-control devices 查看）",
                "Also on   {others} (see android-control devices)"
            )
        } else {
            actl_l10n::trf!(
                "另外接着  {others}（android-control select 切换）",
                "Also on   {others} (switch with android-control select)"
            )
        };
        println!("{line}");
    }
    match (&s.pinned, s.pinned_by_env) {
        (Some(p), true) => println!(
            "{}",
            actl_l10n::trf!("选设备    ANDROID_SERIAL 固定为 {p}", "Device    pinned by ANDROID_SERIAL to {p}")
        ),
        (Some(p), false) if s.no_switch => println!(
            "{}",
            actl_l10n::trf!(
                "选设备    选定了 {p}（读不了实例登记，现在不能换设备）",
                "Device    {p} selected (the instance registry can't be read: no switching now)"
            )
        ),
        // beside named instances the default one can't go back to automatic: select auto isn't offered
        (Some(p), false) if s.no_auto => println!(
            "{}",
            actl_l10n::trf!(
                "选设备    选定了 {p}（有命名实例时，默认实例只控制选定的这台）",
                "Device    {p} selected (beside named instances the default instance controls only the one selected)"
            )
        ),
        (Some(p), false) => println!(
            "{}",
            actl_l10n::trf!(
                "选设备    选定了 {p}（android-control select auto 改回自动选）",
                "Device    {p} selected (android-control select auto for automatic)"
            )
        ),
        // beside named instances the default one doesn't choose by itself
        (None, _) if s.no_auto && s.no_switch => println!(
            "{}",
            actl_l10n::tr!(
                "选设备    没选定（读不了实例登记，现在不能选设备）",
                "Device    none selected (the instance registry can't be read: no selecting now)"
            )
        ),
        (None, _) if s.no_auto => println!(
            "{}",
            actl_l10n::tr!(
                "选设备    没选定（有命名实例时默认实例不自动选：android-control select <serial> 选定一台）",
                "Device    none selected (beside named instances the default instance doesn't choose one: select one with android-control select <serial>)"
            )
        ),
        (None, _) if !others.is_empty() => println!(
            "{}",
            actl_l10n::tr!(
                "选设备    自动（正在控制的那台断开才换）",
                "Device    automatic (switches only when the controlled one disconnects)"
            )
        ),
        (None, _) => {}
    }
    if s.device.is_some() {
        let live = if s.live_input {
            actl_l10n::tr!(
                "可用（scrcpy-server：实时画面、实时手指、Unicode 输入、应用名）",
                "available (scrcpy-server: live video, live finger, Unicode typing, app names)"
            )
        } else {
            actl_l10n::tr!(
                "不可用（没有 scrcpy-server，只用 adb 的 input 命令；android-control setup 可以取得它）",
                "unavailable (no scrcpy-server, adb's input commands only; android-control setup can fetch it)"
            )
        };
        println!("{}", actl_l10n::trf!("实时输入  {live}", "Live      {live}"));
    }
    let unlock = match (s.auto_unlock, s.unlock_disabled) {
        (_, true) => actl_l10n::tr!(
            "已停用（之前输错过，android-control unlock-reset 重新启用）",
            "disabled (a wrong PIN or password earlier; re-enable with android-control unlock-reset)"
        ),
        (true, false) => actl_l10n::tr!("已启用", "enabled"),
        (false, false) => actl_l10n::tr!("未启用", "off"),
    };
    println!("{}", actl_l10n::trf!("自动解锁  {unlock}", "Unlock    {unlock}"));
    println!(
        "{}",
        actl_l10n::trf!(
            "通知      {}",
            "Notify    {}",
            if s.notify_configured {
                actl_l10n::tr!("已配置", "configured")
            } else {
                actl_l10n::tr!("未配置", "not configured")
            }
        )
    );
    println!("{}", actl_l10n::tr!("\n最近日志：", "\nRecent log:"));
    for l in s.log_tail {
        println!("  {l}");
    }
    Ok(())
}

/// The phone as `status` shows it: name, model, Android version and serial, leaving out what isn't known
fn phone_line(d: &actl_device::DeviceInfo) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !d.name.is_empty() {
        parts.push(d.name.clone());
    }
    if !d.product_type.is_empty() && d.product_type != d.name {
        parts.push(d.product_type.clone());
    }
    if !d.product_version.is_empty() {
        parts.push(format!("Android {}", d.product_version));
    }
    parts.push(actl_l10n::trf!("序列号 {}", "serial {}", d.serial));
    parts.join("  ")
}

pub(crate) async fn notify_test(socket: &Path, data_dir: &Path, only: Option<&str>) -> anyhow::Result<()> {
    use actl_daemon::notify::{Event, Target, send};
    let cfg = actl_daemon::Config::from_env(data_dir).notify;
    let channels =
        usize::from(cfg.bark_key.is_some()) + usize::from(cfg.tg_bot_token.is_some() && cfg.tg_chat_id.is_some());
    if channels == 0 {
        bail!(
            "{}",
            actl_l10n::tr!(
                "没有配置通知渠道：运行 android-control setup --reconfigure 选「通知」，\
             或在 ~/.config/android-control/env 里填 BARK_KEY、或 TG_BOT_TOKEN + TG_CHAT_ID，再重启守护进程",
                "No notification channel configured: run android-control setup --reconfigure and pick notifications, or set BARK_KEY, or TG_BOT_TOKEN + TG_CHAT_ID, in ~/.config/android-control/env and restart the daemon"
            )
        );
    }
    let events: Vec<Event> =
        Event::samples().into_iter().filter(|e| only.is_none_or(|n| e.sample_name() == n)).collect();
    if events.is_empty() {
        let names: Vec<&str> = Event::samples().iter().map(|e| e.sample_name()).collect();
        bail!("{}", actl_l10n::trf!("没有这类事件，可选：{}", "No such event; choose from: {}", names.join(" / ")));
    }
    // the device the daemon controls, as a real notification names it; without the daemon, a sample
    let target = match tokio::time::timeout(Duration::from_secs(2), snapshot(socket)).await {
        Ok(Ok(s)) if s.device.is_some() => Target::of(s.device.as_ref()),
        _ => Target::sample(),
    };
    let mut failed = 0;
    for e in &events {
        let (title, body) = e.title_body(&target);
        let ok = send(&cfg, &actl_l10n::trf!("[测试] {title}", "[test] {title}"), &body).await;
        println!(
            "{}",
            actl_l10n::trf!(
                "{} {:<14} {title}（{ok}/{channels} 个渠道成功）",
                "{} {:<14} {title} ({ok}/{channels} channels succeeded)",
                if ok == channels { "✅" } else { "❌" },
                e.sample_name()
            )
        );
        failed += usize::from(ok < channels);
        // Bark merges messages of one group that come too close together: space them out
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    if failed > 0 {
        bail!(
            "{}",
            actl_l10n::trf!(
                "{failed} 条没有全部发出去，详见上面的 WARN 日志",
                "{failed} notification(s) were not sent to every channel, see the WARN log above"
            )
        );
    }
    Ok(())
}
