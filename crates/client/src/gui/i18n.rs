//! 界面语言：系统语言是中文时用中文，否则用英文。

/// 界面语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    /// 中文。
    Zh,
    /// 英文。
    En,
}

/// 按区域名选语言：`zh`、`zh-CN`、`zh_TW.UTF-8` 之类是中文，其余（包括取不到）是英文。
#[must_use]
pub fn lang_for(locale: Option<&str>) -> Lang {
    let primary = locale
        .unwrap_or_default()
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or_default();
    if primary.eq_ignore_ascii_case("zh") {
        Lang::Zh
    } else {
        Lang::En
    }
}

impl Lang {
    /// 存盘用的代号。
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    /// 这种语言的用户是否优先走 IPv6 直连：英文（海外，IPv6 普及、质量好）是；
    /// 中文（国内跨运营商 IPv6 常常比 IPv4 差）只比延迟。
    #[must_use]
    pub const fn prefers_ipv6(self) -> bool {
        matches!(self, Self::En)
    }
}

/// 用户在界面里选的语言存在数据目录的这个文件里（`zh` 或 `en`）；没有时跟随系统。
pub const LANG_FILE: &str = "lang.txt";

/// 用户选过的语言；没选过（或文件读不懂）时为 `None`。
#[must_use]
pub fn saved_lang(dir: &std::path::Path) -> Option<Lang> {
    match std::fs::read_to_string(dir.join(LANG_FILE)).ok()?.trim() {
        "zh" => Some(Lang::Zh),
        "en" => Some(Lang::En),
        _ => None,
    }
}

/// 记住用户选的语言。
pub fn save_lang(dir: &std::path::Path, lang: Lang) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(LANG_FILE), lang.code())
}

/// 记住用户的语言选择；`None` 是“跟随系统”：删掉保存的选择（本来就没有也不算出错）。
pub fn save_lang_choice(dir: &std::path::Path, choice: Option<Lang>) -> std::io::Result<()> {
    match choice {
        Some(lang) => save_lang(dir, lang),
        None => std::fs::remove_file(dir.join(LANG_FILE)).or_else(|e| {
            (e.kind() == std::io::ErrorKind::NotFound)
                .then_some(())
                .ok_or(e)
        }),
    }
}

/// 语言菜单里的选项：跟随系统（没有保存的选择）、简体中文、English。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LangChoice {
    /// 跟随系统。
    Auto,
    /// 简体中文。
    Zh,
    /// English。
    En,
}

impl LangChoice {
    /// 全部选项，按菜单顺序。
    pub const ALL: [Self; 3] = [Self::Auto, Self::Zh, Self::En];

    /// 用户保存的选择（没有就是跟随系统）。
    #[must_use]
    pub const fn of(saved: Option<Lang>) -> Self {
        match saved {
            None => Self::Auto,
            Some(Lang::Zh) => Self::Zh,
            Some(Lang::En) => Self::En,
        }
    }

    /// 要保存的选择：跟随系统是 `None`。
    #[must_use]
    pub const fn lang(self) -> Option<Lang> {
        match self {
            Self::Auto => None,
            Self::Zh => Some(Lang::Zh),
            Self::En => Some(Lang::En),
        }
    }

    /// 侧栏按钮上的短名：自动、中文、English。
    #[must_use]
    pub const fn short(self, s: &Strings) -> &'static str {
        match self {
            Self::Auto => s.lang_short_auto,
            Self::Zh => s.lang_short_zh,
            Self::En => s.lang_short_en,
        }
    }

    /// 菜单里的全名：跟随系统、简体中文、English。
    #[must_use]
    pub const fn full(self, s: &Strings) -> &'static str {
        match self {
            Self::Auto => s.appearance_system,
            Self::Zh => s.lang_menu_zh,
            Self::En => s.lang_menu_en,
        }
    }
}

/// 实际使用的语言：`PEERDESK_LANG` 环境变量优先，其次用户选过的，最后跟随系统。
#[must_use]
pub fn effective_lang(dir: &std::path::Path) -> Lang {
    let forced = std::env::var("PEERDESK_LANG")
        .ok()
        .filter(|v| !v.is_empty());
    match forced {
        Some(f) => lang_for(Some(&f)),
        None => saved_lang(dir).unwrap_or_else(system_lang),
    }
}

/// 当前系统的界面语言。`PEERDESK_LANG` 可以覆盖（例如 `en`、`zh`）。
#[must_use]
pub fn system_lang() -> Lang {
    let forced = std::env::var("PEERDESK_LANG")
        .ok()
        .filter(|v| !v.is_empty());
    lang_for(forced.or_else(sys_locale::get_locale).as_deref())
}

/// 这种语言的全部界面文字。
#[must_use]
pub const fn strings(lang: Lang) -> &'static Strings {
    match lang {
        Lang::Zh => &ZH,
        Lang::En => &EN,
    }
}

/// 界面文字。
#[allow(missing_docs)]
#[derive(Debug)]
pub struct Strings {
    /// 这套文字是哪种语言（失败原因的文字按它取，见 `reasons.rs`）。
    pub lang: Lang,
    pub app_title: &'static str,
    pub this_device: &'static str,
    pub allow_control: &'static str,
    pub port: &'static str,
    /// 被控开启时端口不能改的说明。
    pub port_locked: &'static str,
    pub addresses: &'static str,
    pub no_addresses: &'static str,
    pub refresh: &'static str,
    pub copy: &'static str,
    pub copied: &'static str,
    pub fingerprint: &'static str,
    pub password: &'static str,
    pub new_password: &'static str,
    pub password_hint: &'static str,
    pub host_off: &'static str,
    pub host_starting: &'static str,
    pub host_listening: &'static str,
    pub host_handshaking: &'static str,
    pub host_controlled: &'static str,
    /// 屏幕或键鼠打不开、不能开启被控时的提示（后面接原因）。
    pub host_unavailable: &'static str,
    pub host_stopping: &'static str,
    pub controller: &'static str,
    pub disconnect: &'static str,
    pub inputs_received: &'static str,
    pub register_server: &'static str,
    pub server_addr: &'static str,
    pub server_pin: &'static str,
    pub registered: &'static str,
    pub connect_title: &'static str,
    pub remote_addr: &'static str,
    pub connect: &'static str,
    pub recent: &'static str,
    pub via_server: &'static str,
    pub device: &'static str,
    pub connect_self: &'static str,
    pub ready: &'static str,
    pub connecting: &'static str,
    pub connected: &'static str,
    /// 网络状况：丢包（{n} 是百分数）。
    pub net_loss: &'static str,
    /// 丢包多时的建议。
    pub net_loss_hint: &'static str,
    /// 网络状况：延迟高（{n} 是毫秒）。
    pub net_latency: &'static str,
    /// 延迟高时的建议。
    pub net_latency_hint: &'static str,
    /// 网络状况：带宽不够。
    pub net_bandwidth: &'static str,
    /// 带宽不够时的说明。
    pub net_bandwidth_hint: &'static str,
    pub you_disconnected: &'static str,
    pub stats: &'static str,
    /// 详情面板。
    pub d_title: &'static str,
    /// 详情面板。
    pub d_local: &'static str,
    /// 详情面板。
    pub d_remote: &'static str,
    /// 详情面板。
    pub d_path: &'static str,
    /// 详情面板。
    pub d_rtt: &'static str,
    /// 详情面板。
    pub d_router: &'static str,
    /// 详情面板。
    pub d_loss: &'static str,
    /// 详情面板。
    pub d_queue: &'static str,
    /// 详情面板。
    pub d_net: &'static str,
    /// 详情面板。
    pub d_recv: &'static str,
    /// 详情面板。
    pub d_picture: &'static str,
    /// 详情面板。
    pub d_decoder: &'static str,
    /// 详情面板。
    pub d_reaction: &'static str,
    /// 详情面板。
    pub d_fec: &'static str,
    /// 详情面板。
    pub d_encoder: &'static str,
    /// 详情面板。
    pub d_encode: &'static str,
    /// 详情面板。
    pub d_fps: &'static str,
    /// 详情面板。
    pub d_bitrate: &'static str,
    /// 详情面板。
    pub d_profile: &'static str,
    /// 详情面板。
    pub d_capture: &'static str,
    /// 详情面板。
    pub d_unknown: &'static str,
    /// 详情面板。
    pub d_none: &'static str,
    /// 详情面板。
    pub d_old_peer: &'static str,
    /// 详情面板。
    pub d_good: &'static str,
    /// 详情面板。
    pub d_fair: &'static str,
    /// 详情面板。
    pub d_poor: &'static str,
    /// 详情面板。
    pub d_waiting: &'static str,
    /// 详情面板。
    pub d_slowest: &'static str,
    pub fps: &'static str,
    pub bitrate: &'static str,
    pub rtt: &'static str,
    pub latency: &'static str,
    pub path: &'static str,
    pub resolution: &'static str,
    pub direct: &'static str,
    pub relay: &'static str,
    pub not_available: &'static str,
    pub live_stats_pending: &'static str,
    pub selecting_route: &'static str,
    pub session_handshake: &'static str,
    pub waiting_frame: &'static str,
    /// 最小化主窗口。
    pub minimize: &'static str,
    pub close: &'static str,
    pub fps_limit: &'static str,
    pub err_bad_port: &'static str,
    pub err_bad_addr: &'static str,
    pub err_bad_pin: &'static str,
    pub err_bad_server: &'static str,
    pub err_need_target: &'static str,
    /// 直接连接时必须填写密码。
    pub err_need_password: &'static str,
    /// 设备码。
    pub device_code: &'static str,
    /// 保存。
    pub save: &'static str,
    /// 已保存。
    pub saved: &'static str,
    /// 打开日志文件夹。
    pub open_logs: &'static str,
    /// 设置里“连接记录”开关的名字。
    pub diag_records: &'static str,
    /// 连接记录开关的说明：记什么、不记什么、放在哪、存几份。
    pub diag_records_hint: &'static str,
    /// 设置里“上传诊断日志和崩溃摘要”开关的名字。
    pub log_upload: &'static str,
    /// 上传诊断日志的说明：上传什么、为什么、传到哪、去掉了什么、可以关。
    pub log_upload_hint: &'static str,
    /// 没找到兜底用的系统中文字体：原因和办法。
    pub font_fallback_missing: &'static str,
    /// 主窗口：“这台电脑”。
    pub this_pc: &'static str,
    /// 开关：允许别人连接。
    pub allow_incoming: &'static str,
    /// 状态标签：等别人连接。
    pub badge_waiting: &'static str,
    /// 说明：等别人连接时。
    pub hint_waiting: &'static str,
    /// 说明：开关关着。
    pub hint_host_off: &'static str,
    /// 说明：正在开启。
    pub hint_starting: &'static str,
    /// 说明：没设置服务器，没有设备码。
    pub hint_bad_server: &'static str,
    /// 说明：系统权限不齐，开不了。
    pub hint_need_permission: &'static str,
    /// 说明：对方正在验证密码。
    pub hint_handshaking: &'static str,
    /// 说明：正在被控制。
    pub hint_controlled: &'static str,
    /// 文字按钮：去设置。
    pub go_settings: &'static str,
    /// 标题：连接另一台电脑。
    pub connect_heading: &'static str,
    /// 按钮：连上以后打开文件管理。
    pub send_files: &'static str,
    /// 连接进度：`{target}` 是设备码或名字。
    pub connecting_to: &'static str,
    /// 没连上的开头：`{target}` 是设备码或名字，后面接原因。
    pub connect_failed: &'static str,
    /// 取消。
    pub cancel: &'static str,
    /// 重试。
    pub retry: &'static str,
    /// 设备列表的切换：最近。
    pub tab_recent: &'static str,
    /// 设备列表的切换：收藏。
    pub tab_favorites: &'static str,
    /// 设备列表的切换：分组。
    pub tab_groups: &'static str,
    /// 设备列表的切换：同一网络。
    pub tab_network: &'static str,
    /// 表头：名称。
    pub col_name: &'static str,
    /// 表头：设备在线状态。
    pub col_status: &'static str,
    /// 表头：上次连接。
    pub col_last: &'static str,
    /// 表头：操作。
    pub col_actions: &'static str,
    /// 行里的按钮：文件。
    pub row_files: &'static str,
    /// 设备行上某个功能已经打开时按钮的说明，`{name}` 是功能名（远程控制、终端、文件）。点它是切到那个窗口。
    pub open_tip: &'static str,
    /// “更多操作”按钮的名字：`{name}` 是设备或分组的名字。
    pub more_actions: &'static str,
    /// 菜单：加入收藏。
    pub add_favorite: &'static str,
    /// 菜单：取消收藏。
    pub remove_favorite: &'static str,
    /// 菜单：改名。
    pub rename: &'static str,
    /// 修改设备名称。
    pub rename_device: &'static str,
    /// 修改分组名称。
    pub rename_group: &'static str,
    /// 设备别名留空的效果。
    pub reset_alias: &'static str,
    /// 菜单：移到分组。
    pub move_to_group: &'static str,
    /// 未分组。
    pub ungrouped: &'static str,
    /// 新建分组。
    pub new_group: &'static str,
    /// 菜单：新建下级分组。
    pub new_subgroup: &'static str,
    /// 菜单：删除分组。
    pub delete_group: &'static str,
    /// 菜单：复制设备码或地址。
    pub copy_address: &'static str,
    /// 菜单：删除这条设备记录。
    pub forget_device: &'static str,
    /// 移除设备的影响。
    pub forget_hint: &'static str,
    /// 设备记录已删除。
    pub device_removed: &'static str,
    /// 删除记录后无法删除保存的密码。
    pub password_remove_failed: &'static str,
    /// 删除分组的影响。
    pub delete_group_hint: &'static str,
    /// 删除分组后的提示。
    pub group_deleted: &'static str,
    /// 输入框提示：分组名称。
    pub group_name_hint: &'static str,
    /// 输入框提示：设备的名字。
    pub device_name_hint: &'static str,
    /// 分组里的设备数：`{n}`。
    pub device_count: &'static str,
    /// 收藏是空的。
    pub empty_favorites: &'static str,
    /// 分组视图是空的。
    pub empty_groups: &'static str,
    /// 同一网络：这一版还不能自动发现。
    pub network_unavailable: &'static str,
    /// 没连过。
    pub ago_never: &'static str,
    /// 刚刚。
    pub ago_now: &'static str,
    /// `{n}` 分钟前。
    pub ago_minutes: &'static str,
    /// `{n}` 小时前。
    pub ago_hours: &'static str,
    /// `{n}` 天前。
    pub ago_days: &'static str,
    /// 设备行的在线状态：在线。
    pub presence_online: &'static str,
    /// 离线（不知道最后在线是什么时候）。
    pub presence_offline: &'static str,
    /// 离线，最后在线的时间：`{ago}`。
    pub presence_offline_ago: &'static str,
    /// 状态未知（后面跟原因）。
    pub presence_unknown: &'static str,
    /// 状态未知的原因：现状还没到。
    pub presence_why_starting: &'static str,
    /// 状态未知的原因：直连地址不经过服务器。
    pub presence_why_direct: &'static str,
    /// 状态未知的原因：还没连上过，不知道指纹。
    pub presence_why_no_id: &'static str,
    /// 状态未知的原因：关注的设备太多。
    pub presence_why_too_many: &'static str,
    /// 状态未知的原因：服务器版本较旧。
    pub presence_why_old_server: &'static str,
    /// 状态未知的原因：和服务器断了：`{why}`。
    pub presence_why_lost: &'static str,
    /// 状态未知的原因：服务器设置有误：`{why}`。
    pub presence_why_no_server: &'static str,
    /// 连接失败、服务器说对方不在线，设备列表里记着最后在线时间：`{ago}`。
    pub offline_cause: &'static str,
    /// 同上，但没看到过它在线。
    pub offline_cause_unknown: &'static str,
    /// 对方不在线时怎么办。
    pub offline_fix: &'static str,
    /// 分组名是空的。
    pub err_group_empty: &'static str,
    /// 名称太长：`{n}` 是上限。
    pub err_name_long: &'static str,
    /// 同一层有同名的分组。
    pub err_group_duplicate: &'static str,
    /// 嵌套太深：`{n}` 是上限。
    pub err_group_deep: &'static str,
    /// 设备或分组已经不在了。
    pub err_gone: &'static str,
    /// 设备列表保存失败的开头，后面接原因。
    pub err_book_save: &'static str,
    /// 本机网络容易直连。
    pub nat_easy: &'static str,
    /// 本机网络难直连。
    pub nat_hard: &'static str,
    /// 按钮：打开文件管理。
    pub open_files: &'static str,
    /// 复制密码。
    pub copy_password: &'static str,
    /// 网络体检。
    pub network_check: &'static str,
    /// 网络重连中。
    pub reconnecting: &'static str,
    /// 免费额度用完的弹框标题。
    pub busy_title: &'static str,
    /// 升级会员按钮。
    pub upgrade: &'static str,
    /// 升级说明。
    pub upgrade_hint: &'static str,
    /// 会员令牌。
    pub account_token: &'static str,
    /// 本机复制的内容太大没有同步（`{mb}` 换成大小）。
    pub clip_local_too_large: &'static str,
    /// 对方复制的内容太大没有同步（`{mb}` 换成大小）。
    pub clip_remote_too_large: &'static str,
    /// 复制了文件但对方版本不支持。
    pub clip_files_unsupported: &'static str,
    /// 远程控制
    pub nav_home: &'static str,
    /// 设备
    pub nav_devices: &'static str,
    /// 设置
    pub nav_settings: &'static str,
    /// 远程控制设备
    pub remote_card: &'static str,
    /// 把设备码和密码告诉对方，对方就能连接本机
    pub this_device_hint: &'static str,
    /// 输入对方设备码或 IP 地址
    pub code_hint: &'static str,
    /// 连接密码
    pub password_input_hint: &'static str,
    /// “记住密码”勾选框。
    pub remember_password: &'static str,
    /// 记住密码的悬停说明。
    pub remember_password_tip: &'static str,
    /// 高级选项
    pub advanced: &'static str,
    /// 显示密码
    pub show_password: &'static str,
    /// 隐藏密码
    pub hide_password: &'static str,
    /// 服务器已连接
    pub server_online: &'static str,
    /// 服务器未连接
    pub server_offline: &'static str,
    /// 未设置服务器
    pub server_invalid: &'static str,
    /// 服务器
    pub section_server: &'static str,
    /// 设置页：用的是官方服务器。
    pub server_official: &'static str,
    /// 设置页：用的是自己的服务器（后面跟地址）。
    pub server_custom: &'static str,
    /// 设置页折叠起来的“高级”。
    pub section_advanced: &'static str,
    /// “高级”里自建服务器那一组的标题和说明。
    pub own_server: &'static str,
    pub own_server_hint: &'static str,
    /// 清空自己的服务器，改回官方服务器。
    pub use_official: &'static str,
    /// 失败提示里的按钮：去服务器设置、复制详情；可展开的原文。
    pub server_settings: &'static str,
    pub copy_details: &'static str,
    /// 远程画面工具条上的短状态（完整原因在悬停提示和画面中间）。
    pub view_state_failed: &'static str,
    pub view_state_ended: &'static str,
    pub details: &'static str,
    /// 网络
    pub section_network: &'static str,
    /// 通用
    pub section_general: &'static str,
    /// 关于
    pub section_about: &'static str,
    /// 语言
    pub language: &'static str,
    /// 版本
    pub version: &'static str,
    /// 还没有连接过的设备。连接一次后会出现在这里。
    pub no_recent: &'static str,
    /// 快捷键
    pub shortcuts: &'static str,
    /// 仅观看
    pub view_only: &'static str,
    /// 开启仅观看
    pub view_only_hint: &'static str,
    /// 恢复控制
    pub view_only_resume: &'static str,
    pub host_view_only: &'static str,
    pub host_view_only_badge: &'static str,
    pub host_view_only_active: &'static str,
    pub host_view_only_remote: &'static str,
    pub host_view_only_hint: &'static str,
    pub host_view_only_service: &'static str,
    pub host_view_only_confirm: &'static str,
    pub host_view_only_enable: &'static str,
    pub host_view_only_disable: &'static str,
    /// 桌面控制端多屏选择。
    pub switch_monitor: &'static str,
    pub switch_monitor_hint: &'static str,
    pub monitor_current: &'static str,
    pub monitor_layout: &'static str,
    pub monitor_numbers: &'static str,
    pub primary_monitor: &'static str,
    pub monitor_label: &'static str,
    pub monitor_focus: &'static str,
    /// 收起工具条
    pub collapse: &'static str,
    /// 展开工具条
    pub expand: &'static str,
    /// 局域网地址
    pub lan_addresses: &'static str,
    /// 开启后，别人可以用设备码连接这台电脑
    pub host_off_hint: &'static str,
    /// 无人值守服务在运行时的状态标签。
    pub unattended: &'static str,
    /// 无人值守服务在运行时的说明。
    pub unattended_hint: &'static str,
    /// 连接
    pub connect_this: &'static str,
    /// 外观
    pub appearance: &'static str,
    /// 跟随系统
    pub appearance_system: &'static str,
    /// 浅色
    pub appearance_light: &'static str,
    /// 深色
    pub appearance_dark: &'static str,
    /// 授权页标题
    pub perm_title: &'static str,
    /// 授权页说明
    pub perm_subtitle: &'static str,
    /// 屏幕录制的作用
    pub perm_screen_what: &'static str,
    /// 辅助功能的作用
    pub perm_input_what: &'static str,
    /// 已授权
    pub perm_granted: &'static str,
    /// 未授权
    pub perm_missing: &'static str,
    /// 第几步
    pub perm_step: &'static str,
    /// 步骤：打开
    pub perm_open_hint: &'static str,
    /// 步骤：打开开关
    pub perm_toggle_hint: &'static str,
    /// 步骤：添加
    pub perm_add_hint: &'static str,
    /// 步骤：解锁
    pub perm_unlock_hint: &'static str,
    /// 步骤：重开
    pub perm_relaunch_hint: &'static str,
    /// 示意图提示
    pub perm_callout: &'static str,
    /// 示意图解锁
    pub perm_unlock: &'static str,
    /// 按钮：请求授权
    pub perm_request: &'static str,
    /// 按钮：打开设置
    pub perm_open_settings: &'static str,
    /// 按钮：重开
    pub perm_relaunch: &'static str,
    /// 完成标题
    pub perm_done_title: &'static str,
    /// 完成说明
    pub perm_done: &'static str,
    /// 首页提示
    pub perm_banner: &'static str,
    /// 首页按钮
    pub perm_start: &'static str,
    /// 设备码获取中
    pub code_pending: &'static str,
    /// IP 直连
    pub ip_direct: &'static str,
    /// 最近连接提示
    pub recent_hint: &'static str,
    /// 设备页说明
    pub devices_hint: &'static str,
    /// 删除记录
    pub forget: &'static str,
    /// 设备列表里的“文件”按钮、侧边栏的“文件管理”页（和它打开的窗口同名）。
    pub file_transfer: &'static str,
    /// 点了“文件”之后的提示。
    pub files_after_connect: &'static str,
    /// 助手：助手。
    pub assistant: &'static str,
    /// 助手：开始菜单。
    pub sc_start: &'static str,
    /// 助手：切换程序。
    pub sc_switch_app: &'static str,
    /// 助手：关闭窗口。
    pub sc_close_window: &'static str,
    /// 助手：任务管理器。
    pub sc_task_manager: &'static str,
    /// 助手：锁屏。
    pub sc_lock: &'static str,
    /// 助手：显示桌面。
    pub sc_show_desktop: &'static str,
    /// 助手：截图。
    pub sc_screenshot: &'static str,
    /// 助手：复制。
    pub sc_copy: &'static str,
    /// 助手：粘贴。
    pub sc_paste: &'static str,
    /// 助手：全选。
    pub sc_select_all: &'static str,
    /// 助手：撤销。
    pub sc_undo: &'static str,
    /// macOS 上的“开始菜单”：聚焦搜索。
    pub sc_spotlight: &'static str,
    /// macOS 上的“任务管理器”：强制退出。
    pub sc_force_quit: &'static str,
    /// 助手：未知（按 Windows 发送）。
    pub os_unknown: &'static str,
    /// 助手：对方系统。
    pub remote_os: &'static str,
    /// 助手：声音。
    pub sound: &'static str,
    /// 助手：剪贴板同步。
    pub clipboard_sync: &'static str,
    /// 助手：全屏。
    pub fullscreen: &'static str,
    /// 原始大小（1:1）的提示。
    pub original_size: &'static str,
    pub stream_settings: &'static str,
    pub stream_per_device: &'static str,
    pub stream_session_only: &'static str,
    pub stream_not_saved: &'static str,
    pub stream_reset: &'static str,
    pub display_tab: &'static str,
    pub quality_tab: &'static str,
    pub picture_host: &'static str,
    pub picture_applied: &'static str,
    pub picture_budget: &'static str,
    pub picture_pending: &'static str,
    pub picture_unsupported: &'static str,
    pub picture_session_hint: &'static str,
    pub fps_received: &'static str,
    pub fps_submitted: &'static str,
    pub fps_received_hint: &'static str,
    pub fps_confirmed: &'static str,
    pub fps_changing: &'static str,
    pub fps_report: &'static str,
    pub fps_design_report: &'static str,
    pub fps_pending: &'static str,
    pub fps_unsupported: &'static str,
    pub stream_resolution: &'static str,
    pub resolution_auto: &'static str,
    pub received_size: &'static str,
    pub resolution_native: &'static str,
    pub resolution_hint: &'static str,
    pub resolution_unsupported: &'static str,

    pub err_identity: &'static str,
    pub warn_unpinned: &'static str,
    pub tray_open: &'static str,
    pub tray_disconnect: &'static str,
    pub tray_quit: &'static str,
    pub tray_tip_idle: &'static str,
    pub tray_tip_active: &'static str,
    pub tray_hint: &'static str,
    pub tray_unavailable: &'static str,
    pub autostart_label: &'static str,
    pub autostart_hint: &'static str,
    pub autostart_previous: &'static str,
    pub autostart_on: &'static str,
    pub autostart_off: &'static str,
    pub autostart_fallback: &'static str,
    pub autostart_failed: &'static str,
    /// 设备列表、远程工具条上的“终端”。
    pub row_terminal: &'static str,
    /// 设备列表里“终端”按钮的提示。
    pub terminal_after_connect: &'static str,
    /// 终端窗口的标题。
    pub term_window_title: &'static str,
    /// 新开标签。
    pub term_new_tab: &'static str,
    /// 关掉标签的提示。
    pub term_close_tab: &'static str,
    /// 结束会话。
    pub term_end_session: &'static str,
    /// 结束会话的说明。
    pub term_end_hint: &'static str,
    /// 菜单：接回其他会话。
    pub term_reattach_menu: &'static str,
    /// 更多操作。
    pub term_more: &'static str,
    /// 复制。
    pub term_copy: &'static str,
    /// 右键菜单“复制”点不了：还没选中文字。
    pub term_copy_select_first: &'static str,
    /// 右键菜单“复制”点不了：对方程序接管了鼠标，要按住 Shift 拖动才能选。
    pub term_copy_shift_drag: &'static str,
    /// 粘贴。
    pub term_paste: &'static str,
    /// 右键菜单粘贴时剪贴板里没有文字。
    pub term_paste_empty: &'static str,
    /// 右键菜单粘贴时读不出剪贴板，`{why}` 是系统给的原因。
    pub term_paste_unreadable: &'static str,
    /// 复制好了。
    pub term_copied: &'static str,
    /// 复制失败（系统不让写剪贴板），`{why}` 是系统给的原因。
    pub term_copy_failed: &'static str,
    /// 复制后读回来和刚复制的不一样（别的程序占着剪贴板）。
    pub term_copy_readback: &'static str,
    /// 终端窗口里没有远程会话。
    pub term_no_remote: &'static str,
    /// 等远程会话连上。
    pub term_waiting_remote: &'static str,
    /// 没有标签。
    pub term_no_tabs: &'static str,
    /// 正在列会话。
    pub term_listing: &'static str,
    /// 会话列表的标题。
    pub term_pick_title: &'static str,
    /// 会话列表的说明。
    pub term_pick_hint: &'static str,
    /// 接回。
    pub term_pick_reattach: &'static str,
    /// 新开一个会话。
    pub term_pick_new: &'static str,
    /// 取消。
    pub term_pick_cancel: &'static str,
    /// 会话的时间。
    pub term_pick_meta: &'static str,
    /// 已退出的会话。
    pub term_pick_exited: &'static str,
    /// 没有标题的会话。
    pub term_session_n: &'static str,
    /// 列不出会话。
    pub term_list_failed: &'static str,
    /// 重试。
    pub term_retry: &'static str,
    /// 正在打开。
    pub term_connecting: &'static str,
    /// 重连中。
    pub term_reconnecting: &'static str,
    /// 等远程会话回来。
    pub term_waiting_link: &'static str,
    /// 放弃重连。
    pub term_gave_up: &'static str,
    /// 放弃重连的办法。
    pub term_gave_up_fix: &'static str,
    /// 重新接入。
    pub term_reattach: &'static str,
    /// 远程会话结束后的办法。
    pub term_remote_ended_fix: &'static str,
    /// 新开的终端马上被关掉。
    pub term_stream_closed: &'static str,
    /// 办法。
    pub term_stream_closed_fix: &'static str,
    /// 打不开流。
    pub term_open_failed: &'static str,
    /// 办法。
    pub term_open_failed_fix: &'static str,
    /// 对方版本太旧。
    pub term_unsupported: &'static str,
    /// 办法。
    pub term_unsupported_fix: &'static str,
    /// 进程已退出。
    pub term_exited: &'static str,
    /// 跳过输出的分隔线。
    pub term_skipped: &'static str,
    /// 缺字。
    pub term_missing_glyphs: &'static str,
    /// 没有系统中日韩字体。
    pub term_no_cjk_font: &'static str,
    /// 缺字的办法。
    pub term_font_fix: &'static str,
    /// 允许远程终端。
    pub allow_terminal: &'static str,
    /// 允许远程终端的风险。
    pub allow_terminal_hint: &'static str,
    /// 终端会话的数量。
    pub terminal_sessions: &'static str,
    /// 有人在用终端。
    pub terminal_in_use: &'static str,
    /// 关闭远程终端。
    pub terminal_turn_off: &'static str,
    /// 电源菜单（观看窗口工具条）。
    pub power_menu: &'static str,
    /// 菜单项：重启对方电脑。
    pub power_restart: &'static str,
    /// 菜单项：关闭对方电脑。
    pub power_shutdown: &'static str,
    /// 对方版本太旧时菜单项的说明。
    pub power_unsupported: &'static str,
    /// 重启确认框的正文，{name} 是对方电脑名。
    pub power_confirm_restart: &'static str,
    /// 关机确认框的正文。
    pub power_confirm_shutdown: &'static str,
    /// 确认按钮：重启。
    pub power_do_restart: &'static str,
    /// 确认按钮：关机。
    pub power_do_shutdown: &'static str,
    /// 确认框的取消按钮。
    pub power_cancel: &'static str,
    /// 请求已发出，等对方回复。
    pub power_asking: &'static str,
    /// 重启后等对方回来，{elapsed} 是已等的时间。
    pub power_waiting: &'static str,
    /// 看不到对方在线状态时多说的一句。
    pub power_waiting_blind: &'static str,
    /// 对方重启后不会自己上线。
    pub power_no_comeback: &'static str,
    /// 关机完成的提示。
    pub power_shut_down: &'static str,
    /// 等了 5 分钟没等到。
    pub power_gave_up: &'static str,
    /// 对方拒绝，{why} 是原因。
    pub power_refused: &'static str,
    /// 对方做的时候失败了，{why} 是原因。
    pub power_failed: &'static str,
    /// 重连成功。
    pub power_back: &'static str,
    /// 关闭提示。
    pub power_dismiss: &'static str,
    /// 设置：允许对方远程重启、关机。
    pub allow_power: &'static str,
    /// 设置说明。
    pub allow_power_hint: &'static str,
    /// 被控端的提示，{who} 是对方设备的编号（前 8 位）。
    pub power_notice_restart: &'static str,
    /// 被控端的提示。
    pub power_notice_shutdown: &'static str,
    /// 侧栏：首页（启动默认页）。
    pub nav_start: &'static str,
    /// 侧栏：传输。
    pub nav_transfers: &'static str,
    /// 侧栏语言按钮上的短名：跟随系统。
    pub lang_short_auto: &'static str,
    /// 侧栏语言按钮上的短名：简体中文。
    pub lang_short_zh: &'static str,
    /// 侧栏语言按钮上的短名：English。
    pub lang_short_en: &'static str,
    /// 语言菜单里的全名。
    pub lang_menu_zh: &'static str,
    /// 语言菜单里的全名。
    pub lang_menu_en: &'static str,
    /// 侧栏底部品牌块第二行。
    /// 品牌块的提示。
    pub open_website_tip: &'static str,
    /// 页面右上角“更多”按钮的名字。
    pub more_menu: &'static str,
    /// 更多菜单：检查更新。
    pub check_update: &'static str,
    /// 检查更新中。
    pub update_checking: &'static str,
    /// 检查结果：已是最新。
    pub update_latest: &'static str,
    /// 检查结果：有新版本（菜单项），点了下载并安装。{version} 是“v0.1.0 · abc1234”。
    pub update_available: &'static str,
    /// 检查失败。
    pub update_failed: &'static str,
    /// 服务器的回复看不懂。
    pub update_bad_reply: &'static str,
    /// 旧版服务器没有更新功能。
    pub update_none: &'static str,
    /// 主窗口里的提示：有新版本，{version} 是“v0.1.0 · abc1234”。
    pub update_notice: &'static str,
    /// 提示旁的按钮：下载并安装。
    pub update_later: &'static str,
    pub update_prompt_hint: &'static str,
    pub update_current: &'static str,
    pub update_install: &'static str,
    /// 正在下载，{percent} 是百分比。
    pub update_downloading: &'static str,
    /// 下载没成功，{why} 是原因。
    pub update_download_failed: &'static str,
    /// 下载失败后的按钮：重试。
    pub update_retry: &'static str,
    /// 已经打开了安装程序。
    pub update_opened: &'static str,
    /// 下好了，但打不开安装包，{path} 是文件位置，{why} 是原因。
    pub update_open_failed: &'static str,
    /// 下载失败的原因：收到的大小和清单不符。
    pub update_err_size: &'static str,
    /// 下载失败的原因：sha256 校验不符。
    pub update_err_hash: &'static str,
    /// 下载失败的原因：服务器上已经没有这个包。
    pub update_err_missing: &'static str,
    /// 下载失败的原因：同时下载的人太多。
    pub update_err_busy: &'static str,
    /// 更多菜单：官网。
    pub website: &'static str,
    /// 这台电脑卡片的说明。
    pub home_this_hint: &'static str,
    /// 密码说明。
    /// 访问密码
    pub access_title: &'static str,
    /// 临时密码
    pub temporary: &'static str,
    /// 安全密码
    pub security: &'static str,
    /// 两种都可用
    pub either_password: &'static str,
    /// 保存后将移除安全密码，并生成新的临时密码。
    pub access_remove: &'static str,
    /// 无法读取访问密码，已暂停被控。请解锁系统钥匙串后重试。
    pub access_locked: &'static str,
    /// 重新读取
    pub access_retry: &'static str,
    /// 仅使用安全密码。密码加密保存在本机，重启后仍可使用。
    pub security_description: &'static str,
    /// 临时密码或安全密码均可连接。旧版控制端请使用临时密码。
    pub either_description: &'static str,
    /// 留空保留原安全密码
    pub security_keep: &'static str,
    /// 安全密码须为 10 至 128 个字符
    pub security_length: &'static str,
    /// 再次输入安全密码
    pub security_confirm: &'static str,
    /// 两次输入的密码不一致
    pub security_mismatch: &'static str,
    /// 只允许使用安全密码连接
    pub security_only: &'static str,
    pub home_password_note: &'static str,
    /// 右卡标题。
    pub home_connect_title: &'static str,
    /// 剪贴板内容无法作为连接目标。
    pub paste_no_target: &'static str,
    /// 输入框标签。
    pub home_code_or_addr: &'static str,
    /// 密码输入框占位。
    pub home_password_hint: &'static str,
    /// 主按钮。
    pub remote_control: &'static str,
    /// 列表标题。
    pub recent_title: &'static str,
    /// 数量。
    pub recent_count: &'static str,
    /// 筛选后的数量。
    pub recent_count_of: &'static str,
    /// 搜索框占位。
    pub recent_search_hint: &'static str,
    /// 只清空关键字，保留筛选。
    pub clear_search: &'static str,
    /// 搜索框的无障碍名称。
    pub recent_search_label: &'static str,
    /// 筛选。
    pub recent_filter_all: &'static str,
    /// 筛选。
    pub recent_filter_online: &'static str,
    /// 筛选：离线和状态未知。
    pub recent_filter_offline: &'static str,
    /// 清空输入内容。
    pub recent_clear: &'static str,
    /// 清空所有最近连接，包含当前筛选隐藏的设备。
    pub clear_all_recent: &'static str,
    /// 清空后的提示。
    pub recent_cleared: &'static str,
    /// 撤销。
    pub undo: &'static str,
    /// 行尾 × 的提示。
    pub recent_remove_tip: &'static str,
    /// 空状态标题。
    pub recent_empty_title: &'static str,
    /// 空状态说明。
    pub recent_empty_body: &'static str,
    /// 搜索无结果。
    pub recent_no_match: &'static str,
    /// 搜索无结果的按钮。
    pub recent_clear_filters: &'static str,
    /// 读失败。
    pub recent_read_failed: &'static str,
    /// 行右侧的时间。
    pub recent_last: &'static str,
    /// 状态未返回。
    pub presence_checking: &'static str,
    /// 离线行的主按钮。
    pub view_reason: &'static str,
    /// 第二行：地址类型。
    pub kind_ip: &'static str,
    /// 第二行：地址类型。
    pub kind_code: &'static str,
    /// 侧栏徽标的无障碍名称。
    pub transfers_count: &'static str,
    /// 传输窗口和传输页的标题。
    pub xfer_title: &'static str,
    pub xfer_batch_count: &'static str,
    pub xfer_next: &'static str,
    pub xfer_confirming: &'static str,
    /// 粘贴文件时传输窗口的头部。
    pub xfer_paste_head: &'static str,
    /// 粘贴完成后的头部。
    pub xfer_pasted_head: &'static str,
    /// 第一次粘贴要先连文件通道。
    pub xfer_connecting: &'static str,
    /// 列表头部的合计。
    pub xfer_summary: &'static str,
    /// 一行任务右侧的速度和剩余时间。
    pub xfer_speed_eta: &'static str,
    /// 任务第二行：去哪里。
    pub xfer_to: &'static str,
    /// 单个取消的提示。
    pub xfer_cancel: &'static str,
    /// 头部按钮。
    pub xfer_cancel_all: &'static str,
    /// 全部取消的确认。
    pub xfer_cancel_all_ask: &'static str,
    /// 头部按钮。
    pub xfer_clear_done: &'static str,
    /// 连接断了。
    pub xfer_waiting_link: &'static str,
    /// 还没轮到。
    pub xfer_queued: &'static str,
    /// 任务完成。
    pub xfer_done: &'static str,
    /// 完成后的链接。
    pub xfer_open_folder: &'static str,
    /// 失败后的按钮。
    pub xfer_retry: &'static str,
    /// 任务被取消。
    pub xfer_cancelled: &'static str,
    /// 任务失败。
    pub xfer_failed_why: &'static str,
    /// 列表为空。
    pub xfer_none: &'static str,
    pub xfer_ready: &'static str,
    pub xfer_pick_hint: &'static str,
    pub xfer_pick: &'static str,
    pub xfer_connect_hint: &'static str,
    pub xfer_empty: &'static str,
    /// 传输列表的小标题：没传完的、已经结束的。
    pub xfer_section_active: &'static str,
    pub xfer_section_finished: &'static str,
    /// 传输行右侧状态标签的文字（状态有文字，不只靠色）。
    pub xfer_state_running: &'static str,
    pub xfer_state_waiting: &'static str,
    pub xfer_state_failed: &'static str,
    /// 设置·网络里“端口和本机地址”那一块的小标题。
    pub section_ports: &'static str,
    /// 传输窗口的关闭按钮。
    pub xfer_close: &'static str,
    /// 设备页底部状态条：在线数。
    pub devices_online_count: &'static str,
    /// 设备页底部状态条：服务器没连上。
    pub devices_status_unknown: &'static str,
    /// 设置·这台电脑：被控端目标帧率。
    pub host_frame_rate: &'static str,
    pub host_quality: &'static str,
    pub host_quality_hint: &'static str,
    pub host_mode: &'static str,
    pub host_mode_hint: &'static str,
    pub mode_everyday: &'static str,
    pub mode_design: &'static str,
    pub host_quality_service: &'static str,
    pub quality_auto: &'static str,
    pub quality_smooth: &'static str,
    pub quality_hd: &'static str,
    pub quality_ultra: &'static str,
    pub quality_original: &'static str,
    pub fps_adaptive: &'static str,
    pub host_frame_rate_hint: &'static str,
    pub host_design_rate_hint: &'static str,
    pub hide_wallpaper: &'static str,
    pub hide_wallpaper_hint: &'static str,
    pub hide_wallpaper_unavailable: &'static str,
    /// 设置·网络：直连打不通时怎么办。
    pub relay_title: &'static str,
    /// 设置·网络：中继说明。
    pub relay_hint: &'static str,
    /// 打不通时：每次询问。
    pub relay_ask: &'static str,
    /// 打不通时：自动用中继。
    pub relay_auto: &'static str,
    /// 打不通时：不用中继。
    pub relay_never: &'static str,
    /// 打不通时的弹框：标题，`{name}` 是设备名。
    pub relay_dialog_title: &'static str,
    /// 弹框：原因，两端都难打洞。
    pub relay_why_both_hard: &'static str,
    /// 弹框：原因，本机这边难打洞。
    pub relay_why_mine_hard: &'static str,
    /// 弹框：原因，对方那边难打洞。
    pub relay_why_peer_hard: &'static str,
    /// 弹框：原因，普通打洞没有回应。
    pub relay_why_plain: &'static str,
    /// 弹框：改用中继会怎样（官方服务器），`{ms}` 是中继往返。
    pub relay_line: &'static str,
    /// 弹框：改用中继会怎样（官方服务器，中继往返没测到）。
    pub relay_line_no_rtt: &'static str,
    /// 弹框：改用中继会怎样（自建服务器，不提额度）。
    pub relay_line_own: &'static str,
    /// 弹框：改用中继会怎样（自建服务器，中继往返没测到）。
    pub relay_line_own_no_rtt: &'static str,
    /// 弹框、工具条弹层：预览版的额度行。
    pub relay_quota_preview: &'static str,
    /// 弹框：勾选后以后自动用中继。
    pub relay_remember: &'static str,
    /// 弹框：主按钮。
    pub relay_use: &'static str,
    /// 弹框：倒计时，`{n}` 是剩下的秒数。
    pub relay_countdown: &'static str,
    /// 弹框没人点、按取消处理后的说明，`{n}` 是等了多少秒。
    pub relay_timed_out: &'static str,
    /// 工具条徽标：直连。
    pub badge_direct: &'static str,
    /// 工具条徽标：中继。
    pub badge_relay: &'static str,
    /// 工具条、主窗口左下角：预览版的额度（紧凑一行）。
    pub relay_preview_short: &'static str,
    /// 主窗口左下角：连的是自建服务器。
    pub relay_own_server: &'static str,
    /// 主窗口左下角：已打开会话的中继流量，`{size}` 是实际采样大小。
    pub relay_sidebar_usage: &'static str,
    /// 主窗口左下角中继流量说明。
    pub relay_sidebar_usage_hint: &'static str,
    /// 工具条：这次访问经过中继的流量，`{size}` 是大小。
    pub relay_used: &'static str,
    /// 工具条建议：中继更快。
    pub suggest_relay_chip: &'static str,
    /// 工具条建议：直连也通。
    pub suggest_direct_chip: &'static str,
    /// 建议弹层：中继更快，`{direct}`、`{relay}` 是连接时测得的往返。
    pub suggest_relay_text: &'static str,
    /// 建议弹层：直连也通，`{direct}` 是连接时测得的往返。
    pub suggest_direct_text: &'static str,
    /// 按钮：改用中继。
    pub switch_to_relay: &'static str,
    /// 按钮：改回直连。
    pub switch_to_direct: &'static str,
    /// 改用中继按钮旁的说明（官方服务器）。
    pub switch_note_quota: &'static str,
    /// 换路径按钮旁的说明。
    pub switch_note: &'static str,
    /// 工具条：正在改用中继。
    pub switching_relay: &'static str,
    /// 工具条：正在改回直连。
    pub switching_direct: &'static str,
    /// 工具条提示：改回直连没成功。
    pub switch_failed_direct: &'static str,
    /// 工具条提示：改用中继没成功。
    pub switch_failed_relay: &'static str,
    /// 设置·这台电脑：权限清单标题。
    pub perm_check_title: &'static str,
    /// 设置·这台电脑：权限清单的按钮。
    pub perm_check_fix: &'static str,
    /// 传输行：排到最前。
    pub xfer_to_top: &'static str,
    /// 传输行：往前挪一位。
    pub xfer_move_up: &'static str,
    /// 传输行：展开。
    pub xfer_expand: &'static str,
    /// 传输行：收起。
    pub xfer_collapse: &'static str,
    /// 传输详情：本机目录。
    pub xfer_local_dir: &'static str,
    /// 传输详情：对方目录。
    pub xfer_remote_dir: &'static str,
    /// 终端：后台线程没了。
    pub term_thread_gone: &'static str,
    /// 终端：连接不在了。
    pub term_link_gone: &'static str,
    /// 终端：线程起不来。
    pub term_thread_fail: &'static str,
    /// 连接已断开。
    pub link_closed: &'static str,
    /// 文件管理：对方版本太旧。
    pub fm_old: &'static str,
    /// 文件管理：没选中东西。
    pub fm_none: &'static str,
    /// 文件管理：没连上。
    pub fm_offline: &'static str,
    /// 文件管理：打开多项。
    pub fm_open_one: &'static str,
    /// 文件管理：打开对方的文件。
    pub fm_open_remote_file: &'static str,
    /// 文件管理：粘贴时没有复制过。
    pub fm_paste_empty: &'static str,
    /// 文件管理：同栏粘贴。
    pub fm_paste_same: &'static str,
    /// 文件管理：重命名多项。
    pub fm_rename_one: &'static str,
    /// macOS 的回收站名。
    pub fm_trash_mac: &'static str,
    /// Windows、Linux 的回收站名。
    pub fm_trash_other: &'static str,
    /// 菜单：打开。
    pub fm_open: &'static str,
    /// 菜单：上传。
    pub fm_upload: &'static str,
    /// 菜单：下载。
    pub fm_download: &'static str,
    /// 菜单：复制。
    pub fm_copy: &'static str,
    /// 菜单：粘贴。
    pub fm_paste: &'static str,
    /// 菜单：重命名。
    pub fm_rename: &'static str,
    /// 菜单：删除。
    pub fm_delete_to: &'static str,
    /// 菜单：新建文件夹。
    pub fm_new_folder: &'static str,
    /// 菜单：新建文件。
    pub fm_new_file: &'static str,
    /// 新建文件的默认名。
    pub fm_new_file_txt: &'static str,
    /// 菜单：刷新。
    pub fm_refresh: &'static str,
    /// 菜单：复制路径。
    pub fm_copy_path: &'static str,
    /// 菜单和窗口：属性。
    pub fm_properties: &'static str,
    /// 拖影、确认框里多项的写法。
    pub fm_and_more: &'static str,
    /// 拖放：放进自己里面。
    pub fm_drop_into_self: &'static str,
    /// 拖放：对方不支持移动。
    pub fm_drop_old: &'static str,
    /// 重命名：重名。
    pub fm_name_exists: &'static str,
    /// 删除确认：本机。
    pub fm_whose_local: &'static str,
    /// 删除确认：对方电脑。
    pub fm_whose_remote: &'static str,
    /// 删除确认标题。
    pub fm_delete_q: &'static str,
    /// 永久删除确认标题。
    pub fm_delete_perm_q: &'static str,
    /// 删除确认正文：本机。
    pub fm_body_trash_local: &'static str,
    /// 删除确认正文：对方。
    pub fm_body_trash_remote: &'static str,
    /// 永久删除确认正文。
    pub fm_body_perm: &'static str,
    /// 确认按钮：移到回收站。
    pub fm_move_to: &'static str,
    /// 确认按钮：永久删除。
    pub fm_delete_forever: &'static str,
    /// 属性：文件夹。
    pub fm_p_folder: &'static str,
    /// 属性：某种扩展名的文件。
    pub fm_p_file_ext: &'static str,
    /// 属性：文件。
    pub fm_p_file: &'static str,
    /// 属性：名称。
    pub fm_p_name: &'static str,
    /// 属性：位置。
    pub fm_p_where: &'static str,
    /// 属性：类型。
    pub fm_p_kind: &'static str,
    /// 属性：大小。
    pub fm_p_size: &'static str,
    /// 属性：大小的值。
    pub fm_p_bytes: &'static str,
    /// 属性：修改时间。
    pub fm_p_modified: &'static str,
    /// 属性：未知。
    pub fm_p_unknown: &'static str,
    /// 属性：时间带时区。
    pub fm_p_utc: &'static str,
    /// 属性：已选。
    pub fm_p_selected: &'static str,
    /// 属性：已选的值。
    pub fm_p_selected_val: &'static str,
    /// 属性：总大小。
    pub fm_p_total: &'static str,
    /// 属性：总大小的值。
    pub fm_p_total_val: &'static str,
    /// 读不了本机文件夹的办法。
    pub fm_hint_denied_local: &'static str,
    /// 读不了对方文件夹的办法。
    pub fm_hint_denied_remote: &'static str,
    /// 文件夹不存在的办法。
    pub fm_hint_gone: &'static str,
    /// 文件管理窗口标题。
    pub fm_title: &'static str,
    /// 选中了一台设备时的窗口标题开头（后面接“ - 名字（系统）设备码”）。
    pub fm_title_peer: &'static str,
    /// 窗口标题里系统两边的括号。
    pub fm_os_open: &'static str,
    /// 同上（右边）。
    pub fm_os_close: &'static str,
    /// 对方栏标题上换设备的提示（有多台设备时标题是个下拉）。
    pub fm_peer_device: &'static str,
    /// 文件管理顶栏：没有会话。
    pub fm_no_session: &'static str,
    /// 文件管理顶栏：提示先连设备。
    pub fm_need_session: &'static str,
    /// 文件管理顶栏：连不上。
    pub fm_old_or_offline: &'static str,
    /// 文件管理顶栏：对方不支持改动。
    pub fm_old_ops: &'static str,
    /// 栏标题：本机。
    pub fm_local: &'static str,
    /// 栏标题：对方。
    pub fm_remote: &'static str,
    /// 位置下拉。
    pub fm_places: &'static str,
    /// 按钮提示。
    pub fm_up_tip: &'static str,
    /// 按钮提示。
    pub fm_refresh_tip: &'static str,
    /// 按钮提示。
    pub fm_upload_tip: &'static str,
    /// 按钮提示。
    pub fm_download_tip: &'static str,
    /// 目录太大。
    pub fm_too_many: &'static str,
    /// 列：名称。
    pub fm_col_name: &'static str,
    /// 列：大小。
    pub fm_col_size: &'static str,
    /// 列：修改时间。
    pub fm_col_modified: &'static str,
    /// 列头提示。
    pub fm_sort_tip: &'static str,
    /// 目录加载中。
    pub fm_loading: &'static str,
    /// 空文件夹。
    pub fm_empty_folder: &'static str,
    /// 目录打不开。
    pub fm_open_failed: &'static str,
    /// 空状态。
    pub fm_empty_big: &'static str,
    /// 空状态：没连上。
    pub fm_not_connected_big: &'static str,
    /// 空状态：没有内容。
    pub fm_nothing: &'static str,
    /// 删除确认：列表后的总数。
    pub fm_more_items: &'static str,
    /// 删除确认：升级到永久删除。
    pub fm_delete_perm_btn: &'static str,
    /// 提示。
    pub fm_delete_perm_tip: &'static str,
    /// 错误：没连上。
    pub fm_not_connected_retry: &'static str,
    /// 错误：没回答。
    pub fm_no_answer: &'static str,
    /// 错误：答复不对。
    pub fm_reply_odd: &'static str,
    /// 提示。
    pub fm_open_remote_hint: &'static str,
    /// 错误：打不开本机的东西。
    pub fm_cant_open: &'static str,
    /// 远程画面工具条：文件管理。
    pub fm_toolbar_files: &'static str,
    /// 文件通道连接失败。
    pub xfer_why_ended: &'static str,
    /// 对方不支持。
    pub xfer_why_old: &'static str,
    /// 连接超时。
    pub xfer_why_timeout: &'static str,
    /// 取不到对方目录。
    pub xfer_why_places: &'static str,
    /// 没有位置。
    pub xfer_why_empty: &'static str,
    /// 粘贴窗口里的说明。
    pub xfer_big_note: &'static str,
    /// 关窗口时的提示标题。
    pub close_xfer_title: &'static str,
    /// 关窗口时的提示正文。
    pub close_xfer_body: &'static str,
    /// 默认按钮。
    pub close_xfer_keep: &'static str,
    /// 危险按钮。
    pub close_xfer_stop: &'static str,
    /// 回到窗口。
    pub close_xfer_back: &'static str,
    /// 一个任务有多个条目时的名字。
    pub xfer_and_more: &'static str,
    /// 粘贴失败时的头部（原因在下面的提示条里）。
    pub xfer_failed_head: &'static str,
    /// 下载任务第二行：从哪里来。
    pub xfer_from: &'static str,
    /// 设备的文件会话没有了。
    pub xfer_session_gone: &'static str,
    /// 全部取消确认里的“不取消”。
    pub xfer_confirm_keep: &'static str,
    /// 从最近连接里删掉一条之后的提示，{name} 是设备名。
    pub recent_removed: &'static str,
    /// 检查更新的线程没有给出结果就结束了。
    pub update_aborted: &'static str,
}

/// 中文。
pub const ZH: Strings = Strings {
    lang: Lang::Zh,
    app_title: "PeerDesk 测试版",
    this_device: "本机",
    allow_control: "允许远程控制",
    port: "端口",
    port_locked: "先在首页关闭“本机”被控，才能修改端口",
    addresses: "本机地址",
    no_addresses: "没有找到局域网地址",
    refresh: "刷新",
    copy: "复制",
    copied: "已复制",
    fingerprint: "设备指纹",
    password: "密码",
    new_password: "换一个",
    password_hint: "把地址和密码告诉控制端。每次启动都会换新密码。",
    host_off: "未开启",
    host_starting: "正在开启…",
    host_listening: "等待连接",
    host_handshaking: "对方正在验证",
    host_controlled: "正在被控制",
    host_unavailable: "不能开启远程控制：没有采集屏幕或控制键鼠的权限。macOS 请在“系统设置 → 隐私与安全性”里给 PeerDesk 打开“屏幕录制”和“辅助功能”，然后重新打开 PeerDesk",
    host_stopping: "正在关闭…",
    controller: "控制端",
    disconnect: "断开",
    inputs_received: "收到的输入",
    register_server: "服务器（用设备码连接）",
    server_addr: "服务器地址（IP:端口）",
    server_pin: "服务器指纹（可选）",
    registered: "已在服务器登记，设备码",
    connect_title: "连接",
    remote_addr: "对方设备码或地址",
    connect: "连接",
    recent: "最近连接",
    via_server: "本机在服务器上登记、得到设备码；连接别人时也用它按设备码查找。默认用官方服务器，什么都不用填。",
    device: "被控端指纹",
    connect_self: "连接本机（自测）",
    ready: "就绪",
    connecting: "正在连接…",
    connected: "已连接",
    net_loss: "丢包 {n}%",
    net_loss_hint: "网络丢包较多，画面可能卡顿。多半是 Wi-Fi 信号弱或有干扰：靠近路由器、改用 5 GHz Wi-Fi 或网线。",
    net_latency: "延迟 {n} ms",
    net_latency_hint: "网络延迟较高，操作会慢半拍。对方离得远、网络拥堵，或者没能直连（走中继）。",
    net_bandwidth: "带宽不足",
    net_bandwidth_hint: "网络带宽不够，画面已自动降低清晰度和帧率。关掉占用网络的下载、视频可以改善。",
    you_disconnected: "你断开了连接",
    stats: "详情 (F12)",
    d_title: "连接详情",
    d_local: "本机（控制端）",
    d_remote: "对方（被控端）",
    d_path: "连接路径",
    d_rtt: "往返延迟",
    d_router: "到路由器",
    d_loss: "丢包",
    d_queue: "排队延迟",
    d_net: "网络状况",
    d_recv: "接收码率",
    d_picture: "接收画面",
    d_decoder: "解码",
    d_reaction: "操作到画面",
    d_fec: "纠错",
    d_encoder: "编码器",
    d_encode: "编码耗时",
    d_fps: "帧率",
    d_bitrate: "码率（实际 / 目标）",
    d_profile: "码率策略",
    d_capture: "采集分辨率",
    d_unknown: "测不出",
    d_none: "—",
    d_old_peer: "对方是老版本，没有发送状态",
    d_good: "正常",
    d_fair: "一般",
    d_poor: "差",
    d_waiting: "等待数据…",
    d_slowest: "最慢",
    fps: "帧率",
    bitrate: "码率",
    rtt: "往返延迟",
    latency: "画面延迟",
    path: "路径",
    resolution: "分辨率",
    direct: "直连",
    relay: "中继",
    not_available: "暂无",
    live_stats_pending: "会话结束时给出",
    selecting_route: "正在选择连接路径…",
    session_handshake: "正在建立安全会话…",
    waiting_frame: "正在等待首帧画面…",
    minimize: "最小化",
    close: "关闭",
    fps_limit: "目标帧率上限",
    err_bad_port: "端口必须是 1 到 65535 之间的数字",
    err_bad_addr: "地址的格式应当是 IP:端口，例如 192.168.1.20:4433",
    err_bad_pin: "指纹应当是 64 个十六进制字符（可以从对方界面上复制）",
    err_bad_server: "服务器地址的格式应当是 IP:端口",
    err_need_target: "请输入设备码或地址",
    err_need_password: "请输入临时密码或安全密码",
    device_code: "设备码",
    save: "保存",
    saved: "服务器设置已保存",
    open_logs: "打开日志文件夹",
    diag_records: "连接记录",
    diag_records_hint: "每次连接在本机记下一份小记录（延迟、码率、帧率、丢包等数字），用来改进连接质量。不记画面、键盘鼠标内容、地址、设备码和电脑名。只存在本机的 records 文件夹里，最近 20 次或 200 MB。",
    log_upload: "上传诊断日志和崩溃摘要",
    log_upload_hint: "会话结束后，日志和连接记录会上传到你设置的服务器（默认使用官方服务器），用于排查卡顿和连接问题。上传前会移除 IP 地址、MAC 地址和 Wi-Fi 名称。日志不含画面、键盘鼠标内容和密码。崩溃后再次启动时，只上报版本、系统、架构和源码行列号。关闭后不再上传。",
    font_fallback_missing: "系统里没找到中文字体，文件名里的生僻字会显示成方框。装上思源黑体（Linux 上是 fonts-noto-cjk 包）再重新打开程序。",
    this_pc: "这台电脑",
    allow_incoming: "允许别人连接",
    badge_waiting: "等别人连接",
    hint_waiting: "把设备码和密码告诉对方。每次会话结束后可以换一个密码。",
    hint_host_off: "开启后，对方可以用设备码和密码连接。",
    hint_starting: "正在准备，几秒钟就好。",
    hint_bad_server: "自己的服务器地址填得不对，所以没有设备码。同一网络里的电脑可以用 IP 地址连过来。",
    hint_need_permission: "系统还没授权屏幕和输入，开不了。按上面的提示完成授权。",
    hint_handshaking: "有人正在输入密码。",
    hint_controlled: "对方现在能看到屏幕、操作键盘和鼠标。",
    go_settings: "去设置",
    connect_heading: "连接另一台电脑",
    send_files: "传文件",
    connecting_to: "正在连接 {target}",
    connect_failed: "没连上 {target}：",
    cancel: "取消",
    retry: "重试",
    tab_recent: "最近",
    tab_favorites: "收藏",
    tab_groups: "分组",
    tab_network: "同一网络",
    col_name: "名称",
    col_status: "状态",
    col_last: "上次连接",
    col_actions: "操作",
    row_files: "文件",
    open_tip: "{name}已打开，点击切到前台",
    more_actions: "更多操作：{name}",
    add_favorite: "加入收藏",
    remove_favorite: "取消收藏",
    rename: "改名",
    rename_device: "修改设备名称",
    rename_group: "修改分组名称",
    reset_alias: "留空可恢复原来的设备名称",
    move_to_group: "移到分组…",
    ungrouped: "未分组",
    new_group: "新建分组",
    new_subgroup: "新建下级分组",
    delete_group: "删除分组",
    copy_address: "复制设备码",
    forget_device: "移除设备",
    forget_hint: "这台电脑上的设备记录和已保存的密码会一起删除。对方电脑上的文件不受影响。",
    device_removed: "已移除设备记录",
    password_remove_failed: "设备记录已移除，未能删除保存的密码。",
    delete_group_hint: "组内设备会回到“未分组”，下级分组会移到上一级。设备和密码会保留。",
    group_deleted: "分组已删除，里面的设备回到“未分组”",
    group_name_hint: "分组名称",
    device_name_hint: "设备名称",
    device_count: "{n} 台",
    empty_favorites: "还没有收藏。在设备那一行的“…”里选“加入收藏”。",
    empty_groups: "还没有设备。连接一次后会出现在这里，再建分组来整理。",
    network_unavailable: "这一版还不能自动发现同一网络里的电脑。在对方电脑的“设置”里看局域网地址，填到上面的输入框就能直连。",
    presence_online: "在线",
    presence_offline: "离线",
    presence_offline_ago: "离线 · {ago}",
    presence_unknown: "状态未知",
    presence_why_starting: "正在获取",
    presence_why_direct: "直连地址不经过服务器",
    presence_why_no_id: "连接一次后才能查",
    presence_why_too_many: "关注的设备太多（最多 256 台）",
    presence_why_old_server: "服务器版本较旧，看不到在线状态",
    presence_why_lost: "和服务器的连接断了（{why}），正在重连",
    presence_why_no_server: "服务器设置有误（{why}）",
    offline_cause: "对方不在线（最后在线 {ago}）。",
    offline_cause_unknown: "对方不在线。",
    offline_fix: "等对方开机、打开 PeerDesk 后再连。",
    ago_never: "没连过",
    ago_now: "刚刚",
    ago_minutes: "{n} 分钟前",
    ago_hours: "{n} 小时前",
    ago_days: "{n} 天前",
    err_group_empty: "分组要有名称",
    err_name_long: "名称太长，最多 {n} 个字",
    err_group_duplicate: "这一层已经有同名的分组，换一个名称",
    err_group_deep: "分组最多嵌套 {n} 层",
    err_gone: "这一项已经不在了，可能刚被删掉",
    err_book_save: "设备列表没存上：",
    nat_easy: "本机网络支持直连",
    nat_hard: "本机网络较难直连，可能走中继",
    open_files: "打开文件管理",
    copy_password: "复制密码",
    network_check: "网络体检（NAT、路由器、服务器、IPv6、端口映射）",
    reconnecting: "正在重新连接",
    busy_title: "免费服务器拥挤",
    upgrade: "升级会员，走 VIP 通道",
    upgrade_hint: "会员走付费集群的专用通道，不受免费额度限制。会员购买即将开放；已有会员令牌的，在窗口下方“服务器”里填写“会员令牌”。",
    account_token: "会员令牌（可选）",
    clip_local_too_large: "复制的内容太大（{mb} MB），没有同步到对方；文件超过 20 MB 请用文件管理",
    clip_files_unsupported: "对方的 PeerDesk 版本不支持复制粘贴文件，请升级对方，或用文件管理",
    nav_home: "远程控制",
    nav_devices: "设备",
    nav_settings: "设置",
    remote_card: "远程控制设备",
    this_device_hint: "把设备码和密码告诉对方，对方就能连接本机",
    code_hint: "输入对方设备码或 IP 地址",
    password_input_hint: "连接密码",
    remember_password: "记住密码",
    remember_password_tip: "加密保存在本机",
    advanced: "高级选项",
    show_password: "显示密码",
    hide_password: "隐藏密码",
    server_online: "服务器已连接",
    server_offline: "服务器未连接",
    server_invalid: "服务器地址有误",
    section_server: "服务器",
    server_official: "官方服务器（默认）",
    server_custom: "自己的服务器",
    section_advanced: "高级",
    own_server: "使用自己的服务器",
    own_server_hint: "只有自建了 PeerDesk 服务器才需要填。地址留空就用官方服务器。",
    use_official: "改回官方服务器",
    server_settings: "服务器设置",
    copy_details: "复制详情",
    view_state_failed: "连接失败",
    view_state_ended: "已断开",
    details: "详情",
    section_network: "网络",
    section_general: "通用",
    section_about: "关于",
    language: "语言",
    version: "版本",
    no_recent: "还没有连接过的设备。连接一次后会出现在这里。",
    shortcuts: "快捷键",
    view_only: "仅观看",
    view_only_hint: "仅观看：本窗口不再发送键鼠输入，暂停双向剪贴板同步。其他窗口不受影响。",
    switch_monitor: "切换显示器",
    switch_monitor_hint: "从列表切换会重新连接。输入前请先点击目标窗口。",
    monitor_current: "当前显示器",
    monitor_layout: "位置示意",
    monitor_numbers: "按编号排列",
    primary_monitor: "主显示器",
    monitor_label: "显示器",
    monitor_focus: "多屏控制已连接。请先左键点击目标窗口，再使用键盘。",
    view_only_resume: "仅观看已开启。点击恢复本窗口的远程控制和剪贴板同步。",
    host_view_only: "只允许别人观看这台电脑",
    host_view_only_badge: "对方仅允许观看",
    host_view_only_active: "正在共享画面",
    host_view_only_remote: "对方只允许观看，无法在本窗口恢复控制。",
    host_view_only_hint: "只共享画面，禁止键鼠、声音、双向剪贴板、文件、终端和电源操作。旧版控制端可能仍显示按钮，操作会被拒绝。设置仅适用于本应用的入站连接。",
    host_view_only_service: "当前设备由独立无人值守服务提供，此开关不控制该服务。",
    host_view_only_confirm: "更改将断开本应用的所有入站连接。开启后会结束现有远程终端，关闭后会恢复原有权限。",
    host_view_only_enable: "开启仅观看",
    host_view_only_disable: "恢复控制权限",
    collapse: "收起工具条",
    expand: "展开工具条",
    lan_addresses: "局域网地址",
    host_off_hint: "开启后，别人可以用设备码连接这台电脑",
    unattended: "无人值守",
    unattended_hint: "无人值守服务正在运行。连接时请使用管理员设置的无人值守密码。锁屏或登录期间，系统可能会限制屏幕共享。",
    connect_this: "连接",
    appearance: "外观",
    appearance_system: "跟随系统",
    appearance_light: "浅色",
    appearance_dark: "深色",
    perm_title: "授权",
    perm_subtitle: "这台 Mac 需要以下两项权限，别人才能看到屏幕、操作鼠标键盘。只需设置一次。",
    perm_screen_what: "让对方看到这台电脑的屏幕",
    perm_input_what: "让对方操作这台电脑的鼠标和键盘",
    perm_granted: "已授权",
    perm_missing: "未授权",
    perm_step: "第 {n} 步",
    perm_open_hint: "点下面的按钮，系统会弹出授权提示或打开设置",
    perm_toggle_hint: "在列表里找到 PeerDesk，打开右边的开关",
    perm_add_hint: "列表里没有 PeerDesk？点列表下面的“+”，在“应用程序”里选择 PeerDesk",
    perm_unlock_hint: "先点左下角的锁，输入这台电脑的密码",
    perm_relaunch_hint: "系统提示“退出并重新打开”时点它；也可以点下面的按钮",
    perm_callout: "打开这个开关",
    perm_unlock: "点锁解锁",
    perm_request: "请求授权",
    perm_open_settings: "打开系统设置",
    perm_relaunch: "重新打开 PeerDesk",
    perm_done_title: "全部设置好了",
    perm_done: "现在别人可以远程控制这台 Mac 了。",
    perm_banner: "这台 Mac 还需要授权，别人才能远程控制它",
    perm_start: "开始设置",
    code_pending: "正在获取设备码…",
    ip_direct: "IP 直连",
    recent_hint: "单击填入，双击直接连接",
    devices_hint: "连接过的设备会出现在这里",
    forget: "删除",
    file_transfer: "文件管理",
    files_after_connect: "打开这台设备的文件管理，不弹出远程画面（需要时输入密码）",
    clip_remote_too_large: "对方复制的内容太大（{mb} MB），没有同步过来；文件超过 20 MB 请用文件管理",
    assistant: "助手",
    sc_start: "开始菜单",
    sc_switch_app: "切换程序",
    sc_close_window: "关闭窗口",
    sc_task_manager: "任务管理器",
    sc_lock: "锁屏",
    sc_show_desktop: "显示桌面",
    sc_screenshot: "截图",
    sc_copy: "复制",
    sc_paste: "粘贴",
    sc_select_all: "全选",
    sc_undo: "撤销",
    sc_spotlight: "聚焦搜索",
    sc_force_quit: "强制退出",
    os_unknown: "未知（按 Windows 发送）",
    remote_os: "对方系统",
    sound: "声音",
    clipboard_sync: "剪贴板同步",
    fullscreen: "全屏",
    original_size: "本地按 1:1 显示",
    stream_settings: "帧率、分辨率与画质",
    stream_per_device: "为这台设备记住设置",
    stream_session_only: "仅本次连接有效",
    stream_not_saved: "仅本次有效，保存失败",
    stream_reset: "恢复自动",
    display_tab: "显示",
    quality_tab: "画质",
    picture_host: "被控端设置",
    picture_applied: "最近生效",
    picture_budget: "码率上限",
    picture_pending: "等待被控端确认画质和模式…",
    picture_unsupported: "当前连接不支持调整画质和模式，请更新被控端。",
    picture_session_hint: "调整对后续帧生效。自动沿用对方画质，设计优先细节，最高 30 fps。原画仍为有损压缩。",
    fps_received: "接收 {fps} fps",
    fps_submitted: "提交 {fps} fps",
    fps_received_hint: "最近 1 秒，接收统计解码完成的帧，提交统计本机交给界面显示的新帧。同一帧只算一次。画面不变时可能为 0。未测量显示器的实际刷新率。",
    fps_confirmed: "上次确认目标 {target} · 调整对后续帧生效",
    fps_changing: "待确认 {selected} · 上次确认目标 {target}",
    fps_report: "被控端上限 {host} fps · 调节上限 {current} fps",
    fps_design_report: "被控端上限 {host} fps（设计）· 调节上限 {current} fps",
    fps_pending: "等待被控端报告帧率上限…",
    fps_unsupported: "当前连接不支持设置帧率，请更新被控端。",
    stream_resolution: "传输分辨率上限",
    resolution_auto: "自动（跟随窗口）",
    received_size: "当前画面尺寸",
    resolution_native: "跟随被控端",
    resolution_hint: "仅调整传输画面，不更改对方屏幕。网络受限时可能更低。1:1 显示时，放不下的画面会等比缩小。",
    resolution_unsupported: "当前连接不支持固定上限。自动和原生模式仍可能随网络降档。",
    err_identity: "无法读取或创建本机身份",
    warn_unpinned: "没有核对指纹：无法确认连到的是你的设备",
    tray_open: "打开 PeerDesk",
    tray_disconnect: "断开连接",
    tray_quit: "退出 PeerDesk",
    tray_tip_idle: "PeerDesk：没有人连接",
    tray_tip_active: "PeerDesk：有人正在连接这台电脑",
    tray_hint: "PeerDesk 还在后台运行，这台电脑仍可被连接。从托盘（菜单栏）图标可以打开窗口或退出。",
    tray_unavailable: "当前桌面没有系统托盘，关闭窗口将停止远程访问。",
    autostart_label: if cfg!(target_os = "macos") { "登录时启动 PeerDesk" } else { "开机时启动 PeerDesk" },
    autostart_hint: if cfg!(target_os = "macos") { "下次登录时启动，意外退出后自动恢复。请在系统设置中允许登录项。从菜单栏选择“退出”可停止运行。" } else { "意外退出后自动恢复。从托盘选择“退出”可停止运行。" },
    autostart_previous: "已有登录项与当前设置不符。要更新，请先关闭再开启，然后重新登录。",
    autostart_on: if cfg!(target_os = "macos") { "已写入登录项，下次登录时生效" } else { "已开启开机自启和自动恢复" },
    autostart_off: if cfg!(target_os = "macos") { "已关闭登录启动。旧版任务可能持续到注销。" } else { "已关闭开机自启和自动恢复" },
    autostart_fallback: "系统的服务管理器用不了，已改用 PeerDesk 自带的守护进程开机自启（守护进程本身被杀时不会恢复）",
    autostart_failed: "设置开机自启失败",
    row_terminal: "终端",
    terminal_after_connect: "打开这台电脑的终端（shell），不弹出远程画面",
    term_window_title: "PeerDesk — 终端",
    term_new_tab: "新开一个终端",
    term_close_tab: "关掉标签（会话在对方电脑上接着运行，可以再接回）",
    term_end_session: "结束会话",
    term_end_hint: "结束对方电脑上的这个 shell 和它启动的所有程序",
    term_reattach_menu: "接回其他会话…",
    term_more: "更多",
    term_copy: "复制",
    term_copy_select_first: "先拖动鼠标选中要复制的文字",
    term_copy_shift_drag: "对方程序接管了鼠标：按住 Shift 拖动来选中文字",
    term_paste: "粘贴",
    term_paste_empty: "没有可粘贴的：剪贴板里没有文字",
    term_paste_unreadable: "粘贴失败：{why}",
    term_copied: "已复制",
    term_copy_failed: "复制失败：{why}",
    term_copy_readback: "复制没有成功：剪贴板被别的程序占着或改掉了，请再复制一次",
    term_no_remote: "先连接一台电脑：终端走远程会话的连接。",
    term_waiting_remote: "正在等 {device} 连上…",
    term_no_tabs: "没有打开的终端",
    term_listing: "正在查看 {device} 上的终端会话…",
    term_pick_title: "{device} 上有 {n} 个终端会话",
    term_pick_hint: "接回一个，从断开的地方接着看；也可以新开一个。",
    term_pick_reattach: "接回",
    term_pick_new: "新开一个",
    term_pick_cancel: "取消",
    term_pick_meta: "开始于 {started} · 最后输出 {output}",
    term_pick_exited: "已退出（还能看最后的输出）",
    term_session_n: "会话 {id}",
    term_list_failed: "查不到 {device} 上的终端会话",
    term_retry: "重试",
    term_connecting: "正在打开终端…",
    term_reconnecting: "连接断了，正在重新接入（第 {n} 次）。内容留着，接上后从断开的地方接着显示；期间不能输入。",
    term_waiting_link: "连接断了，等远程会话重新连上就接回（会话还在对方电脑上运行）；期间不能输入。",
    term_gave_up: "重新接入了 {n} 次都没成功，会话还在对方电脑上运行。",
    term_gave_up_fix: "检查网络后点“重新接入”。",
    term_reattach: "重新接入",
    term_remote_ended_fix: "重新连接这台电脑后点“重新接入”：会话还在对方电脑上运行。",
    term_stream_closed: "对方马上关掉了终端连接，可能是还不支持终端的旧版本。",
    term_stream_closed_fix: "把对方的 PeerDesk 升级到最新版本后重试。",
    term_open_failed: "打不开终端连接。",
    term_open_failed_fix: "检查和对方的连接后重试；还不行就把详情发给我们。",
    term_unsupported: "对方的 PeerDesk 版本太旧，不支持终端。",
    term_unsupported_fix: "把对方的 PeerDesk 升级到最新版本。",
    term_exited: "进程已退出（代码 {code}）。按回车开一个新的。",
    term_skipped: "跳过了约 {n} 行输出（网络跟不上），完整内容在被控端",
    term_missing_glyphs: "有 {n} 个字这台电脑的字体里没有，显示成了方框。",
    term_no_cjk_font: "没找到系统的中日韩字体，终端里不常用的中文、日文、韩文会显示成方框。",
    term_font_fix: "安装 Noto Sans CJK（Linux 上是 fonts-noto-cjk 包）或文泉驿微米黑，然后重开 PeerDesk。",
    allow_terminal: "允许远程终端",
    allow_terminal_hint: "只向信任的人开放。对方可用你的账户运行任何命令。关闭后，所有终端会话会立即结束。",
    terminal_sessions: "这台电脑上有 {n} 个终端会话在运行（没人连着也不会结束）。",
    terminal_in_use: "对方正在用这台电脑的终端（命令以你的身份运行）",
    terminal_turn_off: "关闭远程终端",
    power_menu: "电源",
    power_restart: "重启对方电脑",
    power_shutdown: "关闭对方电脑",
    power_unsupported: "对方的 PeerDesk 版本不支持远程重启、关机，请先升级对方",
    power_confirm_restart: "要重启“{name}”？\n对方没保存的工作会丢失：所有程序会被强制关闭。",
    power_confirm_shutdown: "要关闭“{name}”？\n对方没保存的工作会丢失：所有程序会被强制关闭。关机后要有人在那台电脑上按电源键才能再开机。",
    power_do_restart: "重启",
    power_do_shutdown: "关机",
    power_cancel: "取消",
    power_asking: "正在向对方发出请求…",
    power_waiting: "正在重启，等对方回来…（已等 {elapsed}）",
    power_waiting_blind: "看不到对方的在线状态，每 10 秒试着连一次。",
    power_no_comeback: "已重启。重启后要有人登录，PeerDesk 才会上线；到时请手动连接。",
    power_shut_down: "已关机，要在那台电脑上按电源键开机。",
    power_gave_up: "等了 5 分钟，对方还没有回来。可能卡在开机、要输入磁盘密码或没有网络，请到那台电脑旁看看。",
    power_refused: "对方没有做：{why}",
    power_failed: "没有成功：{why}",
    power_back: "对方回来了，已重新连接。",
    power_dismiss: "知道了",
    allow_power: "允许对方远程重启、关机",
    allow_power_hint: "默认开启。关闭后，PeerDesk 会拒绝重启和关机请求。完全控制这台电脑的人仍可使用系统菜单。仅观看时不能重启或关机。",
    power_notice_restart: "对方（{who}）正在重启这台电脑，几秒后开始。",
    power_notice_shutdown: "对方（{who}）正在关闭这台电脑，几秒后开始。",
    nav_start: "首页",
    nav_transfers: "传输",
    lang_short_auto: "自动",
    lang_short_zh: "中文",
    lang_short_en: "English",
    lang_menu_zh: "简体中文",
    lang_menu_en: "English",
    open_website_tip: "用浏览器打开 PeerDesk 官网",
    more_menu: "更多",
    check_update: "检查更新",
    update_checking: "正在检查…",
    update_latest: "已是最新版本 {version}",
    update_available: "有新版本 {version} · 下载并安装",
    update_failed: "连不上更新服务器：{why}",
    update_bad_reply: "更新服务器的回复看不懂",
    update_none: "这台服务器不支持更新",
    update_notice: "有新版本 {version}",
    update_later: "稍后再说",
    update_prompt_hint: "下载完成后会校验安装包，再打开安装程序。",
    update_current: "当前版本",
    update_install: "下载并安装",
    update_downloading: "正在下载新版本 {percent}%",
    update_download_failed: "新版本没有下载成功：{why}",
    update_retry: "重试下载",
    update_opened: "已打开安装程序，按提示完成安装",
    update_open_failed: "新版本已下载到 {path}，但打不开：{why}",
    update_err_size: "下载的文件大小不对，已删除",
    update_err_hash: "下载的文件没通过校验（传输出错或被改动），已删除",
    update_err_missing: "服务器上已经没有这个安装包，请重新检查更新",
    update_err_busy: "下载的人太多了，请再试一次",
    website: "官网",
    home_this_hint: "把设备码和密码告诉对方，对方就能连接这台电脑。",
    access_title: "访问密码",
    temporary: "临时密码",
    security: "安全密码",
    either_password: "两种都可用",
    access_remove: "保存后将移除安全密码，并生成新的临时密码。",
    access_locked: "无法读取访问密码，已暂停被控。请解锁系统钥匙串后重试。",
    access_retry: "重新读取",
    security_description: "仅使用安全密码。密码加密保存在本机，重启后仍可使用。",
    either_description: "临时密码或安全密码均可连接。旧版控制端请使用临时密码。",
    security_keep: "留空保留原安全密码",
    security_length: "安全密码须为 10 至 128 个字符",
    security_confirm: "再次输入安全密码",
    security_mismatch: "两次输入的密码不一致",
    security_only: "只允许使用安全密码连接",
    home_password_note: "重启或刷新后临时密码会更换，已连接的会话不受影响。",
    home_connect_title: "连接远程电脑",
    paste_no_target: "剪贴板里没有可用的设备码或 IP 地址",
    home_code_or_addr: "设备码或地址",
    home_password_hint: "临时密码或安全密码",
    remote_control: "远程控制",
    recent_title: "最近连接",
    recent_count: "{n} 台",
    recent_count_of: "{shown} / {total} 台",
    clear_search: "清除搜索内容",
    recent_search_hint: "搜索名字、设备码、IP",
    recent_search_label: "搜索最近连接",
    recent_filter_all: "全部",
    recent_filter_online: "在线",
    recent_filter_offline: "不在线",
    recent_clear: "清空",
    clear_all_recent: "清空全部连接记录",
    recent_cleared: "已清空最近连接",
    undo: "撤销",
    recent_remove_tip: "从最近连接中删除（不会删除设备）",
    recent_empty_title: "还没有连接记录",
    recent_empty_body: "成功连接后，下次可以在这里快速连接。",
    recent_no_match: "没有符合条件的记录",
    recent_clear_filters: "清除搜索和筛选",
    recent_read_failed: "最近连接读取失败：{why}",
    recent_last: "上次连接 {ago}",
    presence_checking: "检查中",
    view_reason: "查看原因",
    kind_ip: "IP 地址",
    kind_code: "设备码",
    transfers_count: "{n} 个进行中",
    xfer_title: "传输",
    xfer_batch_count: "{n} 项",
    xfer_next: "下一项",
    xfer_confirming: "等待确认",
    xfer_paste_head: "正在把 {n} 个文件粘贴到 {name}",
    xfer_pasted_head: "已把 {n} 个文件粘贴到 {name}",
    xfer_connecting: "正在连接 {name} 的文件通道…",
    xfer_summary: "{n} 个进行中 · {speed} · 剩余 {eta}",
    xfer_speed_eta: "{speed} · 剩余 {eta}",
    xfer_to: "→ {name}：{dir}",
    xfer_cancel: "取消传输",
    xfer_cancel_all: "全部取消",
    xfer_cancel_all_ask: "取消全部 {n} 个传输吗？已经传完的文件会保留。",
    xfer_clear_done: "清除已完成",
    xfer_waiting_link: "等待连接恢复，将自动续传",
    xfer_queued: "排队中",
    xfer_done: "完成",
    xfer_open_folder: "打开所在文件夹",
    xfer_retry: "重试",
    xfer_cancelled: "已取消",
    xfer_failed_why: "失败：{why}",
    xfer_none: "暂无传输任务",
    xfer_ready: "在文件管理中拖放文件，或在远程桌面上直接粘贴。",
    xfer_pick_hint: "在设备列表中选择“文件”，即可上传和下载，无需打开远程桌面。",
    xfer_pick: "选择设备",
    xfer_connect_hint: "输入对方的设备码和密码，再选择文件夹按钮。",
    xfer_empty: "没有传输任务。把文件拖进文件管理窗口，或在远程画面里粘贴文件。",
    xfer_section_active: "进行中",
    xfer_section_finished: "已结束",
    xfer_state_running: "传输中",
    xfer_state_waiting: "等待连接",
    xfer_state_failed: "失败",
    section_ports: "端口和本机地址",
    xfer_close: "关闭",
    devices_online_count: "在线 {on}/{total}",
    devices_status_unknown: "在线状态暂不可用",
    host_frame_rate: "原有发送上限",
    host_quality: "发送画质",
    host_quality_hint: "流畅更省流量，原画保留更多细节。所有档位都使用有损压缩。",
    host_quality_service: "无人值守服务正在管理画面，使用日常模式、自动画质和自适应帧率，最高 60 fps。",
    host_mode: "使用模式",
    host_mode_hint: "下次连接生效。日常兼顾流畅度和清晰度，设计优先保留细节。",
    mode_everyday: "日常",
    mode_design: "设计",
    quality_auto: "自动",
    quality_smooth: "流畅",
    quality_hd: "高清",
    quality_ultra: "超清",
    quality_original: "原画",
    fps_adaptive: "自适应",
    host_frame_rate_hint: "保留旧版本设置的上限。连接后，在远程助手中为每台设备选择帧率。",
    host_design_rate_hint: "设计模式最高 30 fps。切回日常后会恢复之前的帧率设置。",
    #[cfg(not(windows))]
    hide_wallpaper: "对远端隐藏桌面壁纸",
    #[cfg(windows)]
    hide_wallpaper: "对远端隐藏部分壁纸",
    #[cfg(not(windows))]
    hide_wallpaper_hint: "下次连接生效，本机壁纸不变。仅支持可单独读取壁纸的 X11 桌面，窗口内的背景仍会显示。",
    #[cfg(windows)]
    hide_wallpaper_hint: "下次连接生效，本机不变。仅限单屏，需已隐藏桌面图标并露出部分壁纸。验证失败会暂停采集。此项仅减少背景干扰，无法保护隐私，帧率可能降低。",
    #[cfg(not(windows))]
    hide_wallpaper_unavailable: "当前桌面无法单独隐藏壁纸，已保留原设置。",
    #[cfg(windows)]
    hide_wallpaper_unavailable: "无法核对壁纸。请确认只有一个显示器、桌面图标已隐藏且壁纸可见。设置未更改。",
    relay_title: "直连失败时",
    relay_hint: "中继通过服务器转发流量，可能提高延迟并消耗中继额度。",
    relay_ask: "每次询问",
    relay_auto: "自动中继",
    relay_never: "仅直连",
    relay_dialog_title: "无法直连「{name}」",
    relay_why_both_hard: "原因：两端都是难打洞的网络（对称型 NAT），打洞几乎不可能成功。",
    relay_why_mine_hard: "原因：你这边的网络难打洞，这次没有打通。",
    relay_why_peer_hard: "原因：对方的网络难打洞，这次没有打通。",
    relay_why_plain: "原因：直连没有回应，可能对方网络封了 UDP。",
    relay_line: "改用中继：画面经服务器转发，延迟约 {ms} ms，会用中继额度。",
    relay_line_no_rtt: "改用中继：画面经服务器转发，会用中继额度。",
    relay_line_own: "改用中继：画面经你的服务器转发，延迟约 {ms} ms。",
    relay_line_own_no_rtt: "改用中继：画面经你的服务器转发。",
    relay_quota_preview: "预览版中继不计费",
    relay_remember: "以后直连失败时自动使用中继",
    relay_use: "使用中继连接",
    relay_countdown: "{n} 秒内不选就按取消处理",
    relay_timed_out: "{n} 秒内没有选择，按取消处理。",
    badge_direct: "直连",
    badge_relay: "中继",
    relay_preview_short: "预览版 · 中继不计费",
    relay_own_server: "自建服务器",
    relay_sidebar_usage: "本次中继 {size}",
    relay_sidebar_usage_hint: "只统计当前打开的会话，关闭后不保留。",
    relay_used: "本次中继 {size}",
    suggest_relay_chip: "中继更快",
    suggest_direct_chip: "直连也通",
    suggest_relay_text: "中继更快：直连 {direct} ms，中继 {relay} ms（连接时实测）",
    suggest_direct_text: "直连也通：直连 {direct} ms（连接时实测），不经过服务器",
    switch_to_relay: "改用中继",
    switch_to_direct: "改回直连",
    switch_note_quota: "用中继额度，切换时画面停约 1 秒",
    switch_note: "切换时画面停约 1 秒",
    switching_relay: "正在改用中继…",
    switching_direct: "正在改回直连…",
    switch_failed_direct: "没能改回直连，继续用中继。",
    switch_failed_relay: "没能改用中继，继续直连。",
    perm_check_title: "权限检查",
    perm_check_fix: "去授权",
    xfer_to_top: "置顶",
    xfer_move_up: "往前挪",
    xfer_expand: "展开",
    xfer_collapse: "收起",
    xfer_local_dir: "本机：{dir}",
    xfer_remote_dir: "对方：{dir}",
    term_thread_gone: "后台连接线程结束了",
    term_link_gone: "远程会话的连接不在了",
    term_thread_fail: "后台连接线程起不来",
    link_closed: "和对方的连接已经断开",
    fm_old: "对方的版本太旧，不支持这个操作。升级对方的 PeerDesk 后可用",
    fm_none: "先选中文件或文件夹",
    fm_offline: "还没连上对方。等连接好再试",
    fm_open_one: "一次只能打开一项",
    fm_open_remote_file: "对方的文件不能直接打开：用“下载到本机”再打开",
    fm_paste_empty: "先在另一栏选中文件，复制一下",
    fm_paste_same: "同一栏里暂不支持复制。拖到文件夹上是移动；要复制到另一边，请到另一栏粘贴",
    fm_rename_one: "一次只能重命名一项",
    fm_trash_mac: "废纸篓",
    fm_trash_other: "回收站",
    fm_open: "打开",
    fm_upload: "上传到对方",
    fm_download: "下载到本机",
    fm_copy: "复制",
    fm_paste: "粘贴",
    fm_rename: "重命名",
    fm_delete_to: "删除（移到{trash}）",
    fm_new_folder: "新建文件夹",
    fm_new_file: "新建文件",
    fm_new_file_txt: "新建文件.txt",
    fm_refresh: "刷新",
    fm_copy_path: "复制路径",
    fm_properties: "属性",
    fm_and_more: "{first} 等 {n} 项",
    fm_drop_into_self: "不能把文件夹移到它自己里面",
    fm_drop_old: "对方的版本太旧，不支持移动。升级对方的 PeerDesk 后可用",
    fm_name_exists: "这里已经有叫 {name} 的项目，请换一个名字",
    fm_whose_local: "本机",
    fm_whose_remote: "对方电脑",
    fm_delete_q: "删除 {names}？",
    fm_delete_perm_q: "永久删除 {names}？",
    fm_body_trash_local: "将移到本机的{trash}，需要时可以从{trash}里找回。",
    fm_body_trash_remote: "将移到对方电脑的{trash}，需要时可以在对方电脑的{trash}里找回。",
    fm_body_perm: "将直接从{whose}上永久删除，不经过{trash}，删除后找不回来。文件夹里的内容也会一起删除。",
    fm_move_to: "移到{trash}",
    fm_delete_forever: "永久删除",
    fm_p_folder: "文件夹",
    fm_p_file_ext: "{ext} 文件",
    fm_p_file: "文件",
    fm_p_name: "名称",
    fm_p_where: "位置",
    fm_p_kind: "类型",
    fm_p_size: "大小",
    fm_p_bytes: "{size}（{bytes} 字节）",
    fm_p_modified: "修改时间",
    fm_p_unknown: "未知",
    fm_p_utc: "{when}（UTC）",
    fm_p_selected: "已选",
    fm_p_selected_val: "{n} 项（{folders} 个文件夹，{files} 个文件）",
    fm_p_total: "文件总大小",
    fm_p_total_val: "{size}（不含文件夹里的内容）",
    fm_hint_denied_local: "没有权限读这个文件夹：换一个位置，或在系统设置里给 PeerDesk 开“完全磁盘访问”",
    fm_hint_denied_remote: "对方的系统不让 PeerDesk 读这个文件夹：换一个位置，或让对方在系统设置里给 PeerDesk 授权",
    fm_hint_gone: "这个位置没有了：点“上一级”，或从“位置”里重新选",
    fm_title: "PeerDesk — 文件管理",
    fm_title_peer: "文件管理",
    fm_os_open: "（",
    fm_os_close: "）",
    fm_peer_device: "换一台对方设备",
    fm_no_session: "（没有远程会话）",
    fm_need_session: "先连上一台设备：文件管理走远程会话的连接",
    fm_old_or_offline: "对方版本太旧（不支持文件管理）或还没连上",
    fm_old_ops: "对方版本较旧：不能在对方删除、重命名、移动（升级对方后可用）",
    fm_local: "本机",
    fm_remote: "对方",
    fm_places: "位置",
    fm_up_tip: "上一级（Backspace）",
    fm_refresh_tip: "刷新（F5）",
    fm_upload_tip: "把选中的传到对方当前打开的文件夹",
    fm_download_tip: "把选中的传到本机当前打开的文件夹",
    fm_too_many: "文件太多，只显示了前 20000 项",
    fm_col_name: "名称",
    fm_col_size: "大小",
    fm_col_modified: "修改时间",
    fm_sort_tip: "点一下按这一列排序，再点一下反过来",
    fm_loading: "加载中…",
    fm_empty_folder: "（空文件夹）",
    fm_open_failed: "打不开：{why}",
    fm_empty_big: "这个文件夹是空的",
    fm_not_connected_big: "还没连上对方",
    fm_nothing: "没有内容",
    fm_more_items: "……等共 {n} 项",
    fm_delete_perm_btn: "永久删除…",
    fm_delete_perm_tip: "不进回收站，删除后找不回来；还会再确认一次",
    fm_not_connected_retry: "还没连上对方，等连接好再试",
    fm_no_answer: "对方没有回答，连接可能断了",
    fm_reply_odd: "对方的答复不对",
    fm_open_remote_hint: "对方的文件不能直接打开：选中后点“下载到本机”",
    fm_cant_open: "打不开 {path}：{why}",
    fm_toolbar_files: "文件管理",
    xfer_why_ended: "连不上 {name} 的文件通道：{why}",
    xfer_why_old: "{name} 的 PeerDesk 版本太旧，不支持文件传输。请把对方升级到最新版后重试。",
    xfer_why_timeout: "等了 {secs} 秒，还没连上 {name} 的文件通道。请确认对方在线、网络通畅后重新粘贴。",
    xfer_why_places: "连上了，但取不到 {name} 上放文件的位置：{why}",
    xfer_why_empty: "{name} 上没有可以放文件的文件夹（没有下载、主目录）。请在文件管理里选一个文件夹再传。",
    xfer_big_note: "文件超过 20 MB，改用文件通道传输，不经过剪贴板。",
    close_xfer_title: "还有 {n} 个文件正在传输",
    close_xfer_body: "继续在后台传吗？关闭窗口后传输会在后台继续，可以在主窗口“传输”里看进度。",
    close_xfer_keep: "继续在后台传",
    close_xfer_stop: "结束传输并关闭",
    close_xfer_back: "取消",
    xfer_and_more: "{first} 等 {n} 项",
    xfer_failed_head: "没能把 {n} 个文件粘贴到 {name}",
    xfer_from: "← {name}：{dir}",
    xfer_session_gone: "文件通道已经关闭",
    xfer_confirm_keep: "保留",
    recent_removed: "已从最近连接中删除 {name}",
    update_aborted: "检查没有完成，请再试一次",
};

/// 英文。
pub const EN: Strings = Strings {
    lang: Lang::En,
    app_title: "PeerDesk (test build)",
    this_device: "This device",
    allow_control: "Allow remote control",
    port: "Port",
    port_locked: "Turn off hosting on the Home page to change the port",
    addresses: "Addresses",
    no_addresses: "No LAN address found",
    refresh: "Refresh",
    copy: "Copy",
    copied: "Copied",
    fingerprint: "Fingerprint",
    password: "Password",
    new_password: "New",
    password_hint: "Give an address and the password to the controller. \
                    A new password is generated on every launch.",
    host_off: "Off",
    host_starting: "Starting…",
    host_listening: "Waiting for a connection",
    host_handshaking: "Verifying the controller",
    host_controlled: "Being controlled",
    host_unavailable: "Remote control is not available: PeerDesk may not capture the screen or control the keyboard and mouse. On macOS, allow PeerDesk under System Settings → Privacy & Security → Screen Recording and Accessibility, then reopen PeerDesk",
    host_stopping: "Stopping…",
    controller: "Controller",
    disconnect: "Disconnect",
    inputs_received: "Input received",
    register_server: "Server (connect by device code)",
    server_addr: "Server address (IP:port)",
    server_pin: "Server fingerprint (optional)",
    registered: "Registered on the server, device code",
    connect_title: "Connect",
    remote_addr: "Device code or address",
    connect: "Connect",
    recent: "Recent",
    via_server: "This device registers on the server to get a device code, and looks up other devices by code there. The official server is used by default; nothing to fill in.",
    device: "Device fingerprint",
    connect_self: "Connect to this device (self-test)",
    ready: "Ready",
    connecting: "Connecting…",
    connected: "Connected",
    net_loss: "{n}% loss",
    net_loss_hint: "The network is dropping packets, so the picture may stutter. Usually weak or noisy Wi-Fi: move closer to the router, or use 5 GHz Wi-Fi or a cable.",
    net_latency: "{n} ms delay",
    net_latency_hint: "High network delay, so actions lag a little. The other computer is far away, the network is congested, or the connection is relayed.",
    net_bandwidth: "Low bandwidth",
    net_bandwidth_hint: "Not enough bandwidth: picture quality and frame rate were lowered automatically. Pausing downloads or videos helps.",
    you_disconnected: "You disconnected",
    stats: "Details (F12)",
    d_title: "Connection details",
    d_local: "This computer (controller)",
    d_remote: "Remote computer (host)",
    d_path: "Path",
    d_rtt: "Round trip",
    d_router: "To router",
    d_loss: "Packet loss",
    d_queue: "Queueing delay",
    d_net: "Network",
    d_recv: "Received bitrate",
    d_picture: "Received picture",
    d_decoder: "Decoder",
    d_reaction: "Action to picture",
    d_fec: "Error correction",
    d_encoder: "Encoder",
    d_encode: "Encode time",
    d_fps: "Frame rate",
    d_bitrate: "Bitrate (actual / target)",
    d_profile: "Rate profile",
    d_capture: "Capture size",
    d_unknown: "n/a",
    d_none: "—",
    d_old_peer: "The remote computer runs an older version and sends no status",
    d_good: "Good",
    d_fair: "Fair",
    d_poor: "Poor",
    d_waiting: "Waiting for data…",
    d_slowest: "slowest",
    fps: "fps",
    bitrate: "bitrate",
    rtt: "rtt",
    latency: "frame latency",
    path: "path",
    resolution: "resolution",
    direct: "direct",
    relay: "relay",
    not_available: "n/a",
    live_stats_pending: "shown when the session ends",
    selecting_route: "Choosing a connection path…",
    session_handshake: "Establishing a secure session…",
    waiting_frame: "Waiting for the first frame…",
    minimize: "Minimize",
    close: "Close",
    fps_limit: "Target FPS cap",
    err_bad_port: "The port must be a number from 1 to 65535",
    err_bad_addr: "Use the form IP:port, for example 192.168.1.20:4433",
    err_bad_pin: "A fingerprint is 64 hex characters (copy it from the other device)",
    err_bad_server: "Use the form IP:port for the server",
    err_need_target: "Enter the other device's code or address",
    err_need_password: "Enter a temporary or security password",
    device_code: "Device code",
    save: "Save",
    saved: "Server settings saved",
    open_logs: "Open log folder",
    diag_records: "Diagnostic records",
    diag_records_hint: "Keeps a small record of each connection on this computer (latency, bitrate, frame rate, packet loss and similar numbers) to help improve connection quality. It never contains the screen, keyboard or mouse content, addresses, device codes or the computer name. Stored only in the records folder here: the last 20 sessions or 200 MB.",
    log_upload: "Upload diagnostic logs and crash summaries",
    log_upload_hint: "After each session, PeerDesk sends logs and connection records to your chosen server (the official server by default) to diagnose lag and connection issues. It removes IP and MAC addresses and Wi-Fi names first. Logs exclude screen content, keystrokes, mouse input and passwords. On restart after a crash, it sends only the build, OS, architecture and source line and column. Turn this off to stop uploads.",
    font_fallback_missing: "No system CJK font was found, so rare characters in file names show as boxes. Install Noto Sans CJK (fonts-noto-cjk on Linux), then reopen the app.",
    this_pc: "This computer",
    allow_incoming: "Allow access",
    badge_waiting: "Ready",
    hint_waiting: "Share the code and password with the other person. You can change the password after each session.",
    hint_host_off: "Enable access to let others connect with your code and password.",
    hint_starting: "Getting ready. This takes a few seconds.",
    hint_bad_server: "Your own server address is not valid, so there is no device code. Computers on the same network can connect by IP address.",
    hint_need_permission: "The system has not granted screen and input access yet. Follow the steps above.",
    hint_handshaking: "Someone is entering the password.",
    hint_controlled: "The other person can see the screen and use the keyboard and mouse.",
    go_settings: "Open settings",
    connect_heading: "Connect to another computer",
    send_files: "Send files",
    connecting_to: "Connecting to {target}",
    connect_failed: "Could not connect to {target}: ",
    cancel: "Cancel",
    retry: "Try again",
    tab_recent: "Recent",
    tab_favorites: "Favorites",
    tab_groups: "Groups",
    tab_network: "Same network",
    col_name: "Name",
    col_status: "Status",
    col_last: "Last connected",
    col_actions: "Actions",
    row_files: "Files",
    open_tip: "{name} is open. Click to bring it to the front",
    more_actions: "More actions: {name}",
    add_favorite: "Add to favorites",
    remove_favorite: "Remove from favorites",
    rename: "Rename",
    rename_device: "Rename device",
    rename_group: "Rename group",
    reset_alias: "Leave blank to restore the device name.",
    move_to_group: "Move to group…",
    ungrouped: "Ungrouped",
    new_group: "New group",
    new_subgroup: "New subgroup",
    delete_group: "Delete group",
    copy_address: "Copy device code",
    forget_device: "Remove device",
    forget_hint: "This removes the device entry and its saved password from this computer. Files on the remote computer are unaffected.",
    device_removed: "Device entry removed",
    password_remove_failed: "Device entry removed. Could not delete the saved password.",
    delete_group_hint: "Devices move to Ungrouped and subgroups move up one level. Devices and saved passwords are kept.",
    group_deleted: "Group deleted. Its devices are now under Ungrouped",
    group_name_hint: "Group name",
    device_name_hint: "Device name",
    device_count: "{n}",
    empty_favorites: "No favorites yet. Open “…” on a device row and choose “Add to favorites”.",
    empty_groups: "No devices yet. They appear here after you connect once; then create groups to organize them.",
    network_unavailable: "This version cannot discover computers on the same network yet. Look up the LAN address in Settings on the other computer and type it in the box above.",
    presence_online: "Online",
    presence_offline: "Offline",
    presence_offline_ago: "Offline · {ago}",
    presence_unknown: "Status unknown",
    presence_why_starting: "checking",
    presence_why_direct: "direct addresses do not go through the server",
    presence_why_no_id: "connect once to find out",
    presence_why_too_many: "too many devices to watch (256 at most)",
    presence_why_old_server: "the server is too old to report online status",
    presence_why_lost: "lost the connection to the server ({why}), reconnecting",
    presence_why_no_server: "the server settings are wrong ({why})",
    offline_cause: "The other device is offline (last online {ago}).",
    offline_cause_unknown: "The other device is offline.",
    offline_fix: "Wait until it is turned on and PeerDesk is open, then connect again.",
    ago_never: "Never",
    ago_now: "Just now",
    ago_minutes: "{n} min ago",
    ago_hours: "{n} h ago",
    ago_days: "{n} d ago",
    err_group_empty: "A group needs a name",
    err_name_long: "Use at most {n} characters.",
    err_group_duplicate: "A group with this name already exists here.",
    err_group_deep: "Groups can be nested {n} levels at most",
    err_gone: "This item no longer exists. It may have just been deleted",
    err_book_save: "The device list could not be saved: ",
    nat_easy: "This network supports direct connections",
    nat_hard: "Direct connections are hard on this network; relay may be used",
    open_files: "Open file manager",
    copy_password: "Copy password",
    network_check: "Network check (NAT, router, server, IPv6, port mapping)",
    reconnecting: "Reconnecting",
    busy_title: "Free servers are busy",
    upgrade: "Upgrade to VIP",
    upgrade_hint: "VIP members use dedicated paid relays without the free-tier limit. Membership is coming soon; if you already have a member token, enter it under Server below.",
    account_token: "Member token (optional)",
    clip_local_too_large: "Copied content is too large ({mb} MB) to sync; use the file manager for files over 20 MB",
    clip_files_unsupported: "The remote PeerDesk is too old to copy and paste files; update it, or use the file manager",
    nav_home: "Remote control",
    nav_devices: "Devices",
    nav_settings: "Settings",
    remote_card: "Control a remote device",
    this_device_hint: "Share this code and password so others can connect",
    code_hint: "Enter a device code or IP address",
    password_input_hint: "Password",
    remember_password: "Remember password",
    remember_password_tip: "Encrypted on this computer",
    advanced: "Advanced",
    show_password: "Show password",
    hide_password: "Hide password",
    server_online: "Server connected",
    server_offline: "Server not connected",
    server_invalid: "Server address is invalid",
    section_server: "Server",
    server_official: "Official server (default)",
    server_custom: "Your own server",
    section_advanced: "Advanced",
    own_server: "Use your own server",
    own_server_hint: "Only needed if you run your own PeerDesk server. Leave the address empty to use the official server.",
    use_official: "Use the official server",
    server_settings: "Server settings",
    copy_details: "Copy details",
    view_state_failed: "Connection failed",
    view_state_ended: "Disconnected",
    details: "Details",
    section_network: "Network",
    section_general: "General",
    section_about: "About",
    language: "Language",
    version: "Version",
    no_recent: "No devices yet. Devices you connect to will appear here.",
    shortcuts: "Shortcuts",
    view_only: "View only",
    view_only_hint: "Stop sending input and pause clipboard sync both ways in this window. Other windows are unaffected.",
    switch_monitor: "Switch display",
    switch_monitor_hint: "Select a row to reconnect. Click the target window before typing.",
    monitor_current: "Viewing display",
    monitor_layout: "Approximate layout",
    monitor_numbers: "By number",
    primary_monitor: "Primary display",
    monitor_label: "Display",
    monitor_focus: "Multiple displays connected. Left-click the target window to enable keyboard input.",
    view_only_resume: "View only is on. Click to resume remote control and clipboard sync in this window.",
    host_view_only: "Allow viewing only on this computer",
    host_view_only_badge: "View only · host",
    host_view_only_active: "Sharing screen",
    host_view_only_remote: "The host allows viewing only. You cannot resume control here.",
    host_view_only_hint: "Share the screen only. Blocks input, sound, clipboard in both directions, files, terminal and power actions. Older viewers may show controls that the host will reject. Applies to incoming connections in this app.",
    host_view_only_service: "The unattended service is hosting this device. This setting does not control that service.",
    host_view_only_confirm: "Changing this setting disconnects all incoming sessions in this app. Enabling it ends remote terminals. Disabling it restores previous permissions.",
    host_view_only_enable: "Enable view only",
    host_view_only_disable: "Restore control",
    collapse: "Hide toolbar",
    expand: "Show toolbar",
    lan_addresses: "LAN addresses",
    host_off_hint: "Turn on to let others connect to this computer",
    unattended: "Unattended",
    unattended_hint: "The unattended service is running. Connect with the unattended password set by the administrator. The system may restrict screen sharing while locked or signing in.",
    connect_this: "Connect",
    appearance: "Appearance",
    appearance_system: "System",
    appearance_light: "Light",
    appearance_dark: "Dark",
    perm_title: "Permissions",
    perm_subtitle: "This Mac needs two permissions so others can see the screen and use the mouse and keyboard. You only do this once.",
    perm_screen_what: "Lets the other side see this screen",
    perm_input_what: "Lets the other side use the mouse and keyboard",
    perm_granted: "Granted",
    perm_missing: "Not granted",
    perm_step: "Step {n}",
    perm_open_hint: "Click the button below. macOS will ask, or open Settings",
    perm_toggle_hint: "Find PeerDesk in the list and turn on its switch",
    perm_add_hint: "PeerDesk not in the list? Click “+” below the list and choose PeerDesk in Applications",
    perm_unlock_hint: "First click the lock at the bottom left and enter your password",
    perm_relaunch_hint: "When macOS asks to “Quit & Reopen”, click it, or use the button below",
    perm_callout: "Turn this on",
    perm_unlock: "Unlock",
    perm_request: "Ask for permission",
    perm_open_settings: "Open System Settings",
    perm_relaunch: "Reopen PeerDesk",
    perm_done_title: "All set",
    perm_done: "Others can now control this Mac remotely.",
    perm_banner: "This Mac needs permission before others can control it",
    perm_start: "Set up",
    code_pending: "Getting device code…",
    ip_direct: "Direct IP",
    recent_hint: "Click to fill in, double-click to connect",
    devices_hint: "Devices you have connected to",
    forget: "Remove",
    file_transfer: "Files",
    files_after_connect: "Open this device's file manager without a remote-view window (enter the password if asked)",
    clip_remote_too_large: "Content copied on the remote ({mb} MB) is too large to sync; use the file manager for files over 20 MB",
    assistant: "Assistant",
    sc_start: "Start menu",
    sc_switch_app: "Switch app",
    sc_close_window: "Close window",
    sc_task_manager: "Task manager",
    sc_lock: "Lock screen",
    sc_show_desktop: "Show desktop",
    sc_screenshot: "Screenshot",
    sc_copy: "Copy",
    sc_paste: "Paste",
    sc_select_all: "Select all",
    sc_undo: "Undo",
    sc_spotlight: "Spotlight",
    sc_force_quit: "Force Quit",
    os_unknown: "unknown (sent as Windows)",
    remote_os: "Remote system",
    sound: "Sound",
    clipboard_sync: "Clipboard sync",
    fullscreen: "Full screen",
    original_size: "Show 1:1 locally",
    stream_settings: "Frame rate, resolution and quality",
    stream_per_device: "Saved for this device",
    stream_session_only: "This session only",
    stream_not_saved: "Not saved on this device",
    stream_reset: "Reset to auto",
    display_tab: "Display",
    quality_tab: "Quality",
    picture_host: "Host setting",
    picture_applied: "Last applied",
    picture_budget: "Bitrate limit",
    picture_pending: "Waiting for the host to confirm quality and mode…",
    picture_unsupported: "Quality and mode controls are unavailable. Update the remote app.",
    picture_session_hint: "Changes apply to new frames. Auto uses the host setting. Design favors detail at up to 30 fps. Original still uses lossy compression.",
    fps_received: "Received {fps} fps",
    fps_submitted: "Submitted {fps} fps",
    fps_received_hint: "Last second. Received counts decoded frames. Submitted counts new frames sent for rendering, once each. Both can be zero when idle. Display refresh rate is not measured.",
    fps_confirmed: "Last confirmed target {target} · New frames only",
    fps_changing: "Pending {selected} · Last confirmed target {target}",
    fps_report: "Host limit {host} fps · Adjusted cap {current} fps",
    fps_design_report: "Host limit {host} fps (Design) · Adjusted cap {current} fps",
    fps_pending: "Waiting for the host to report the frame rate limit…",
    fps_unsupported: "Frame rate control is unavailable. Update the remote app.",
    stream_resolution: "Stream resolution limit",
    resolution_auto: "Auto (window)",
    received_size: "Received picture size",
    resolution_native: "Remote native",
    resolution_hint: "Only the stream changes. Network limits may reduce its size. In 1:1, large pictures shrink to fit.",
    resolution_unsupported: "This connection cannot set a fixed limit. Auto and native may still scale down on slower links.",
    err_identity: "Cannot read or create this device's identity",
    warn_unpinned: "Fingerprint not pinned: cannot confirm this is your device",
    tray_open: "Open PeerDesk",
    tray_disconnect: "Disconnect",
    tray_quit: "Quit PeerDesk",
    tray_tip_idle: "PeerDesk: nobody connected",
    tray_tip_active: "PeerDesk: someone is connected to this computer",
    tray_hint: "PeerDesk is still running in the background and this computer can still be reached. Use the tray (menu bar) icon to open the window or quit.",
    tray_unavailable: "This desktop has no system tray, so closing the window quits PeerDesk (and stops hosting).",
    autostart_label: "Start PeerDesk at login",
    autostart_hint: if cfg!(target_os = "macos") { "Allow this login item in System Settings. Starting at next login, PeerDesk will reopen after a crash. Choose Quit in the menu bar to stop it." } else { "Restart after an unexpected exit. Choose Quit in the system tray to stop PeerDesk." },
    autostart_previous: "An existing login item differs from the current settings. To update it, turn this off and on again, then log out and back in.",
    autostart_on: if cfg!(target_os = "macos") { "Login item saved. It takes effect at next login." } else { "Start at login and auto-restart are on" },
    autostart_off: if cfg!(target_os = "macos") { "Start at login is off. Older jobs may remain active until logout." } else { "Start at login and auto-restart are off" },
    autostart_fallback: "The system service manager is not available, so PeerDesk uses its own guard process at login (it is not restarted if the guard itself is killed)",
    autostart_failed: "Could not set up start at login",
    row_terminal: "Terminal",
    terminal_after_connect: "Open a terminal (shell) on this computer, without a remote-view window",
    term_window_title: "PeerDesk — Terminal",
    term_new_tab: "New terminal",
    term_close_tab: "Close tab (the session keeps running on the other computer; you can reattach)",
    term_end_session: "End session",
    term_end_hint: "Ends this shell and everything it started on the other computer",
    term_reattach_menu: "Reattach a session…",
    term_more: "More",
    term_copy: "Copy",
    term_copy_select_first: "Drag to select the text you want to copy first",
    term_copy_shift_drag: "The program is using the mouse: hold Shift and drag to select text",
    term_paste: "Paste",
    term_paste_empty: "Nothing to paste: the clipboard has no text",
    term_paste_unreadable: "Paste failed: {why}",
    term_copied: "Copied",
    term_copy_failed: "Copy failed: {why}",
    term_copy_readback: "Copy did not take: another program is holding or changing the clipboard. Try again",
    term_no_remote: "Connect to a computer first: the terminal runs over the remote session.",
    term_waiting_remote: "Waiting for {device} to connect…",
    term_no_tabs: "No terminals open",
    term_listing: "Checking terminal sessions on {device}…",
    term_pick_title: "Terminal sessions on {device}: {n}",
    term_pick_hint: "Reattach one to pick up where you left off, or start a new one.",
    term_pick_reattach: "Reattach",
    term_pick_new: "New session",
    term_pick_cancel: "Cancel",
    term_pick_meta: "started {started} · last output {output}",
    term_pick_exited: "exited (the last output is still there)",
    term_session_n: "Session {id}",
    term_list_failed: "Could not list the terminal sessions on {device}",
    term_retry: "Retry",
    term_connecting: "Opening the terminal…",
    term_reconnecting: "Connection lost. Reattaching (attempt {n}). Output continues where it stopped once reattached; typing is paused.",
    term_waiting_link: "Connection lost. Will reattach once the remote session is back (the session is still running on the other computer). Typing is paused.",
    term_gave_up: "Reattaching failed {n} times. The session is still running on the other computer.",
    term_gave_up_fix: "Check the network, then click Reattach.",
    term_reattach: "Reattach",
    term_remote_ended_fix: "Reconnect to this computer, then click Reattach: the session is still running there.",
    term_stream_closed: "The other side closed the terminal right away; it may be an older version without terminal support.",
    term_stream_closed_fix: "Update PeerDesk on the other computer, then retry.",
    term_open_failed: "Could not open the terminal connection.",
    term_open_failed_fix: "Check the connection to the other computer and retry. If it still fails, send us the details.",
    term_unsupported: "PeerDesk on the other computer is too old for the terminal.",
    term_unsupported_fix: "Update PeerDesk on the other computer.",
    term_exited: "The process exited (code {code}). Press Enter to start a new one.",
    term_skipped: "About {n} lines of output were skipped (the network couldn't keep up). The full output is on the host.",
    term_missing_glyphs: "{n} characters are not in this computer's fonts and show as boxes.",
    term_no_cjk_font: "No CJK system font was found, so less common Chinese, Japanese and Korean characters in the terminal show as boxes.",
    term_font_fix: "Install Noto Sans CJK (the fonts-noto-cjk package on Linux) or WenQuanYi Micro Hei, then restart PeerDesk.",
    allow_terminal: "Allow remote terminal",
    allow_terminal_hint: "Only allow people you trust. They can run any command under your account. Turning this off immediately ends all terminal sessions.",
    terminal_sessions: "Terminal sessions running on this computer: {n} (they keep running when nobody is connected).",
    terminal_in_use: "Someone is using this computer's terminal (commands run as you)",
    terminal_turn_off: "Turn off remote terminal",
    power_menu: "Power",
    power_restart: "Restart remote computer",
    power_shutdown: "Shut down remote computer",
    power_unsupported: "The remote PeerDesk is too old to restart or shut down; update it first",
    power_confirm_restart: "Restart “{name}”?\nUnsaved work on that computer will be lost: every program is closed by force.",
    power_confirm_shutdown: "Shut down “{name}”?\nUnsaved work on that computer will be lost: every program is closed by force. Someone has to press its power button to turn it on again.",
    power_do_restart: "Restart",
    power_do_shutdown: "Shut down",
    power_cancel: "Cancel",
    power_asking: "Asking the remote computer…",
    power_waiting: "Restarting, waiting for it to come back… ({elapsed} so far)",
    power_waiting_blind: "Its online status is not visible, so we try to connect every 10 seconds.",
    power_no_comeback: "Restarting. PeerDesk only comes online after someone logs in there; connect again by hand then.",
    power_shut_down: "Shut down. Press the power button on that computer to turn it on.",
    power_gave_up: "It has not come back after 5 minutes. It may be stuck booting, waiting for a disk password or offline; check it in person.",
    power_refused: "Not done: {why}",
    power_failed: "Failed: {why}",
    power_back: "It is back; reconnected.",
    power_dismiss: "OK",
    allow_power: "Allow the other side to restart or shut down this computer",
    allow_power_hint: "Enabled by default. Turning this off blocks restart and shutdown requests in PeerDesk. Anyone with full control can still use the system menu. Viewers cannot restart or shut down this computer.",
    power_notice_restart: "The other side ({who}) is restarting this computer in a few seconds.",
    power_notice_shutdown: "The other side ({who}) is shutting this computer down in a few seconds.",
    nav_start: "Home",
    nav_transfers: "Transfers",
    lang_short_auto: "Auto",
    lang_short_zh: "中文",
    lang_short_en: "English",
    lang_menu_zh: "简体中文",
    lang_menu_en: "English",
    open_website_tip: "Open the PeerDesk website in your browser",
    more_menu: "More",
    check_update: "Check for updates",
    update_checking: "Checking…",
    update_latest: "You have the latest version, {version}",
    update_available: "New version {version} · Download and install",
    update_failed: "Cannot reach the update server: {why}",
    update_bad_reply: "The update server sent a reply we cannot read",
    update_none: "This server does not provide updates",
    update_notice: "New version {version} is available",
    update_later: "Later",
    update_prompt_hint: "PeerDesk will verify the download before opening the installer.",
    update_current: "Current version",
    update_install: "Download and install",
    update_downloading: "Downloading the new version, {percent}%",
    update_download_failed: "The new version was not downloaded: {why}",
    update_retry: "Retry download",
    update_opened: "The installer is open. Follow its steps to finish",
    update_open_failed: "The new version was saved to {path} but could not be opened: {why}",
    update_err_size: "The downloaded file has the wrong size and was deleted",
    update_err_hash: "The downloaded file failed its check (transfer error or changed) and was deleted",
    update_err_missing: "The server no longer has this installer. Check for updates again later",
    update_err_busy: "The server is busy. Try again in a moment",
    website: "Website",
    home_this_hint: "Give the device code and password to the other person and they can connect to this computer.",
    access_title: "Access password",
    temporary: "Temporary password",
    security: "Security password",
    either_password: "Allow either",
    access_remove: "Saving removes the security password and generates a new temporary password.",
    access_locked: "Incoming access is paused. Unlock the system keychain and try again.",
    access_retry: "Try again",
    security_description: "Only the security password is accepted. It stays encrypted on this computer across restarts.",
    either_description: "Both passwords work. Use the temporary password with older controllers.",
    security_keep: "Leave blank to keep your current password",
    security_length: "Use 10 to 128 characters",
    security_confirm: "Confirm the security password",
    security_mismatch: "The passwords do not match",
    security_only: "Security password required",
    home_password_note: "A new password is generated on restart or refresh. Existing sessions stay connected.",
    home_connect_title: "Connect to a remote computer",
    paste_no_target: "Copy a device code or IP address first.",
    home_code_or_addr: "Device code or address",
    home_password_hint: "Temporary password or security password",
    remote_control: "Remote control",
    recent_title: "Recent connections",
    recent_count: "{n} devices",
    recent_count_of: "{shown} of {total} devices",
    clear_search: "Clear search text",
    recent_search_hint: "Search name, code or IP",
    recent_search_label: "Search recent connections",
    recent_filter_all: "All",
    recent_filter_online: "Online",
    recent_filter_offline: "Not online",
    recent_clear: "Clear",
    clear_all_recent: "Clear all recent connections",
    recent_cleared: "Recent connections cleared",
    undo: "Undo",
    recent_remove_tip: "Remove from recent connections (the device is kept)",
    recent_empty_title: "No connections yet",
    recent_empty_body: "Computers you connect to will appear here for quick access.",
    recent_no_match: "Nothing matches",
    recent_clear_filters: "Clear search and filter",
    recent_read_failed: "Could not read recent connections: {why}",
    recent_last: "Last connected {ago}",
    presence_checking: "Checking",
    view_reason: "See why",
    kind_ip: "IP address",
    kind_code: "Device code",
    transfers_count: "{n} in progress",
    xfer_title: "Transfers",
    xfer_batch_count: "{n} items",
    xfer_next: "Next",
    xfer_confirming: "Confirming",
    xfer_paste_head: "Pasting {n} files to {name}",
    xfer_pasted_head: "Pasted {n} files to {name}",
    xfer_connecting: "Connecting the file channel to {name}…",
    xfer_summary: "{n} active · {speed} · {eta} left",
    xfer_speed_eta: "{speed} · {eta} left",
    xfer_to: "→ {name}: {dir}",
    xfer_cancel: "Cancel transfer",
    xfer_cancel_all: "Cancel all",
    xfer_cancel_all_ask: "Cancel all {n} transfers? Files already transferred are kept.",
    xfer_clear_done: "Clear completed",
    xfer_waiting_link: "Waiting for the connection, will resume automatically",
    xfer_queued: "Queued",
    xfer_done: "Done",
    xfer_open_folder: "Open folder",
    xfer_retry: "Retry",
    xfer_cancelled: "Cancelled",
    xfer_failed_why: "Failed: {why}",
    xfer_none: "No transfers yet",
    xfer_ready: "Drag files into the file manager or paste them on the remote desktop.",
    xfer_pick_hint: "Choose Files beside a device to transfer files without opening its desktop.",
    xfer_pick: "Choose a device",
    xfer_connect_hint: "Enter the device code and password, then choose the folder button.",
    xfer_empty: "No transfers. Drag files into the file manager, or paste files in the remote view.",
    xfer_section_active: "In progress",
    xfer_section_finished: "Finished",
    xfer_state_running: "Transferring",
    xfer_state_waiting: "Waiting",
    xfer_state_failed: "Failed",
    section_ports: "Port and addresses",
    xfer_close: "Close",
    devices_online_count: "{on}/{total} online",
    devices_status_unknown: "Online status unavailable",
    host_frame_rate: "Previous sending limit",
    host_quality: "Send quality",
    host_quality_hint: "Smooth saves data. Original preserves more detail. All settings use lossy compression.",
    host_quality_service: "The unattended service manages the picture in Everyday mode with automatic quality and up to 60 fps.",
    host_mode: "Usage mode",
    host_mode_hint: "Applies on the next connection. Everyday balances motion and detail. Design favors detail.",
    mode_everyday: "Everyday",
    mode_design: "Design",
    quality_auto: "Auto",
    quality_smooth: "Smooth",
    quality_hd: "HD",
    quality_ultra: "Ultra HD",
    quality_original: "Original",
    fps_adaptive: "Adaptive",
    host_frame_rate_hint: "This limit was set in an earlier version. Choose a frame rate for each computer in the floating toolbar.",
    host_design_rate_hint: "Design limits the frame rate to 30 fps. Switching back to Everyday restores your previous setting.",
    #[cfg(not(windows))]
    hide_wallpaper: "Hide wallpaper for viewers",
    #[cfg(windows)]
    hide_wallpaper: "Hide parts of the wallpaper for viewers",
    #[cfg(not(windows))]
    hide_wallpaper_hint: "Applies to new connections. Your wallpaper stays visible locally. Requires a separate X11 root wallpaper. Window backgrounds remain visible.",
    #[cfg(windows)]
    hide_wallpaper_hint: "New connections only. Requires one monitor, hidden desktop icons and visible wallpaper. Capture pauses if verification fails. Reduces distractions only. Privacy is not guaranteed and frame rate may drop.",
    #[cfg(not(windows))]
    hide_wallpaper_unavailable: "This desktop cannot separate the wallpaper. Your setting is unchanged.",
    #[cfg(windows)]
    hide_wallpaper_unavailable: "Could not verify the wallpaper. Check for one monitor, hidden desktop icons and some visible wallpaper. The setting is unchanged.",
    relay_title: "When a direct connection fails",
    relay_hint: "Relaying routes traffic through a server. It may increase latency and use your relay quota.",
    relay_ask: "Always ask",
    relay_auto: "Auto relay",
    relay_never: "Direct only",
    relay_dialog_title: "Can't connect directly to “{name}”",
    relay_why_both_hard: "Why: both networks are hard to get through (symmetric NAT), so a direct connection almost never works.",
    relay_why_mine_hard: "Why: your network is hard to get through, and this attempt didn't make it.",
    relay_why_peer_hard: "Why: their network is hard to get through, and this attempt didn't make it.",
    relay_why_plain: "Why: the direct attempt got no reply; their network may block UDP.",
    relay_line: "With the relay, the screen goes through the server with about {ms} ms of delay, and counts toward relay data.",
    relay_line_no_rtt: "With the relay, the screen goes through the server and counts toward relay data.",
    relay_line_own: "With the relay, the screen goes through your server with about {ms} ms of delay.",
    relay_line_own_no_rtt: "With the relay, the screen goes through your server.",
    relay_quota_preview: "Relay is free during the preview",
    relay_remember: "Use the relay automatically from now on, without asking",
    relay_use: "Connect via relay",
    relay_countdown: "Cancels in {n} s if you don't choose",
    relay_timed_out: "No choice was made within {n} seconds, so the connection was cancelled.",
    badge_direct: "Direct",
    badge_relay: "Relay",
    relay_preview_short: "Preview · relay is free",
    relay_own_server: "Self-hosted server",
    relay_sidebar_usage: "Relay usage  {size}",
    relay_sidebar_usage_hint: "Includes open sessions only. Closing a session removes its usage.",
    relay_used: "Relayed {size}",
    suggest_relay_chip: "Relay is faster",
    suggest_direct_chip: "Direct works",
    suggest_relay_text: "The relay is faster: direct {direct} ms, relay {relay} ms (measured when connecting)",
    suggest_direct_text: "Direct also works: {direct} ms (measured when connecting), without going through the server",
    switch_to_relay: "Switch to relay",
    switch_to_direct: "Switch back to direct",
    switch_note_quota: "Uses relay data; the screen pauses about 1 second while switching",
    switch_note: "The screen pauses about 1 second while switching",
    switching_relay: "Switching to relay…",
    switching_direct: "Switching back to direct…",
    switch_failed_direct: "Couldn't switch back to direct, so the relay stays on.",
    switch_failed_relay: "Couldn't switch to the relay, so the direct connection stays on.",
    perm_check_title: "Permission check",
    perm_check_fix: "Grant access",
    xfer_to_top: "Move to top",
    xfer_move_up: "Move up",
    xfer_expand: "Show details",
    xfer_collapse: "Hide details",
    xfer_local_dir: "This computer: {dir}",
    xfer_remote_dir: "Other computer: {dir}",
    term_thread_gone: "The background connection thread ended",
    term_link_gone: "The remote session's connection is gone",
    term_thread_fail: "Could not start the background connection thread",
    link_closed: "The connection to the other computer has closed",
    fm_old: "The other PeerDesk is too old for this. Update it and try again.",
    fm_none: "Select files or folders first.",
    fm_offline: "Not connected yet. Try again once connected.",
    fm_open_one: "Only one item can be opened at a time.",
    fm_open_remote_file: "Files on the other computer can't be opened directly: download them first.",
    fm_paste_empty: "Select files in the other pane and copy them first.",
    fm_paste_same: "Copying within the same pane isn't supported. Dragging onto a folder moves; to copy across, paste in the other pane.",
    fm_rename_one: "Only one item can be renamed at a time.",
    fm_trash_mac: "Trash",
    fm_trash_other: "Recycle Bin",
    fm_open: "Open",
    fm_upload: "Upload to the other computer",
    fm_download: "Download to this computer",
    fm_copy: "Copy",
    fm_paste: "Paste",
    fm_rename: "Rename",
    fm_delete_to: "Delete (move to {trash})",
    fm_new_folder: "New folder",
    fm_new_file: "New file",
    fm_new_file_txt: "New file.txt",
    fm_refresh: "Refresh",
    fm_copy_path: "Copy path",
    fm_properties: "Properties",
    fm_and_more: "{first} and {n} items",
    fm_drop_into_self: "A folder can't be moved into itself.",
    fm_drop_old: "The other PeerDesk is too old to move files. Update it first.",
    fm_name_exists: "There is already an item named {name} here. Choose another name.",
    fm_whose_local: "this computer",
    fm_whose_remote: "the other computer",
    fm_delete_q: "Delete {names}?",
    fm_delete_perm_q: "Permanently delete {names}?",
    fm_body_trash_local: "Will be moved to the {trash} on this computer. You can restore it from there.",
    fm_body_trash_remote: "Will be moved to the {trash} on the other computer. You can restore it from there.",
    fm_body_perm: "Will be permanently deleted from {whose}, bypassing the {trash}. This can't be undone, and folder contents are deleted too.",
    fm_move_to: "Move to {trash}",
    fm_delete_forever: "Delete permanently",
    fm_p_folder: "Folder",
    fm_p_file_ext: "{ext} file",
    fm_p_file: "File",
    fm_p_name: "Name",
    fm_p_where: "Location",
    fm_p_kind: "Type",
    fm_p_size: "Size",
    fm_p_bytes: "{size} ({bytes} bytes)",
    fm_p_modified: "Modified",
    fm_p_unknown: "Unknown",
    fm_p_utc: "{when} (UTC)",
    fm_p_selected: "Selected",
    fm_p_selected_val: "{n} items ({folders} folders, {files} files)",
    fm_p_total: "Total file size",
    fm_p_total_val: "{size} (excluding folder contents)",
    fm_hint_denied_local: "No permission to read this folder: pick another place, or give PeerDesk Full Disk Access in System Settings.",
    fm_hint_denied_remote: "The other system doesn't let PeerDesk read this folder: pick another place, or ask them to grant PeerDesk access in System Settings.",
    fm_hint_gone: "This place no longer exists: click Up, or pick again from Places.",
    fm_title: "PeerDesk — File manager",
    fm_title_peer: "File manager",
    fm_os_open: " (",
    fm_os_close: ") ",
    fm_peer_device: "Switch the remote device",
    fm_no_session: "(no remote session)",
    fm_need_session: "Connect to a device first: the file manager uses a remote session's connection.",
    fm_old_or_offline: "The other PeerDesk is too old (no file manager) or not connected yet.",
    fm_old_ops: "The other PeerDesk is older: it can't delete, rename or move there (update it to enable).",
    fm_local: "This computer",
    fm_remote: "Remote",
    fm_places: "Places",
    fm_up_tip: "Up (Backspace)",
    fm_refresh_tip: "Refresh (F5)",
    fm_upload_tip: "Send the selection to the folder open on the other computer",
    fm_download_tip: "Send the selection to the folder open on this computer",
    fm_too_many: "Too many files: showing the first 20000",
    fm_col_name: "Name",
    fm_col_size: "Size",
    fm_col_modified: "Modified",
    fm_sort_tip: "Click to sort by this column; click again to reverse",
    fm_loading: "Loading…",
    fm_empty_folder: "(empty folder)",
    fm_open_failed: "Can't open: {why}",
    fm_empty_big: "This folder is empty",
    fm_not_connected_big: "Not connected yet",
    fm_nothing: "Nothing here",
    fm_more_items: "…and {n} items in total",
    fm_delete_perm_btn: "Delete permanently…",
    fm_delete_perm_tip: "Bypasses the Recycle Bin and can't be undone; you'll be asked once more",
    fm_not_connected_retry: "Not connected yet. Try again once connected.",
    fm_no_answer: "No answer from the other computer; the connection may be down.",
    fm_reply_odd: "The other side sent an unexpected reply",
    fm_open_remote_hint: "Files on the other computer can't be opened directly: select them and click Download.",
    fm_cant_open: "Can't open {path}: {why}",
    fm_toolbar_files: "File manager",
    xfer_why_ended: "Cannot reach the file channel of {name}: {why}",
    xfer_why_old: "The PeerDesk on {name} is too old for file transfer. Update it and try again.",
    xfer_why_timeout: "Waited {secs} s but the file channel to {name} is not up. Check that it is online, then paste again.",
    xfer_why_places: "Connected, but could not find a place on {name} to put the files: {why}",
    xfer_why_empty: "{name} has no folder to receive files (no Downloads or home). Pick a folder in the file manager.",
    xfer_big_note: "Over 20 MB: sent through the file channel instead of the clipboard.",
    close_xfer_title: "{n} files are still transferring",
    close_xfer_body: "Keep transferring in the background? Transfers continue after the window closes; see them under Transfers in the main window.",
    close_xfer_keep: "Keep transferring in background",
    close_xfer_stop: "Stop transfers and close",
    close_xfer_back: "Cancel",
    xfer_and_more: "{first} · {n} items",
    xfer_failed_head: "Could not paste {n} files to {name}",
    xfer_from: "← {name}: {dir}",
    xfer_session_gone: "The file channel was closed",
    xfer_confirm_keep: "Keep",
    recent_removed: "Removed {name} from recent connections",
    update_aborted: "The check did not finish, please try again",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_selection() {
        for zh in ["zh", "zh-CN", "zh_TW.UTF-8", "ZH-hans", "zh@pinyin"] {
            assert_eq!(lang_for(Some(zh)), Lang::Zh, "{zh}");
        }
        for en in ["en-US", "de_DE.UTF-8", "", "C", "POSIX", "zu"] {
            assert_eq!(lang_for(Some(en)), Lang::En, "{en}");
        }
        assert_eq!(lang_for(None), Lang::En);
        assert_eq!(strings(Lang::Zh).this_device, "本机");
        assert_eq!(strings(Lang::En).this_device, "This device");
    }

    #[test]
    fn environment_overrides_the_system() {
        // 只有这个测试改 PEERDESK_LANG。
        let dir = std::env::temp_dir().join(format!("peerdesk-lang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("PEERDESK_LANG", "zh_CN");
        assert_eq!(system_lang(), Lang::Zh);
        save_lang(&dir, Lang::En).unwrap();
        assert_eq!(effective_lang(&dir), Lang::Zh, "环境变量优先于用户选择");
        std::env::set_var("PEERDESK_LANG", "en");
        assert_eq!(system_lang(), Lang::En);
        std::env::remove_var("PEERDESK_LANG");
        let _ = system_lang();
        // 没有环境变量时用用户选的
        assert_eq!(effective_lang(&dir), Lang::En);
        save_lang(&dir, Lang::Zh).unwrap();
        assert_eq!(effective_lang(&dir), Lang::Zh);
        // 选“自动”：删掉保存的选择；没有保存过时再选一次也不出错
        save_lang_choice(&dir, None).unwrap();
        assert_eq!(saved_lang(&dir), None);
        save_lang_choice(&dir, None).unwrap();
        save_lang_choice(&dir, Some(Lang::En)).unwrap();
        assert_eq!(saved_lang(&dir), Some(Lang::En));
        save_lang(&dir, Lang::Zh).unwrap();
        std::fs::write(dir.join(LANG_FILE), "fr").unwrap();
        assert_eq!(saved_lang(&dir), None);
        let _ = effective_lang(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn language_menu_choices() {
        for choice in LangChoice::ALL {
            assert_eq!(LangChoice::of(choice.lang()), choice);
            assert!(!choice.short(&ZH).is_empty() && !choice.full(&EN).is_empty());
        }
        assert_eq!(LangChoice::Auto.short(&ZH), "自动");
        assert_eq!(LangChoice::Auto.short(&EN), "Auto");
        assert_eq!(LangChoice::Auto.full(&ZH), "跟随系统");
        assert_eq!(LangChoice::Zh.full(&EN), "简体中文");
        assert_eq!(LangChoice::En.short(&ZH), "English");
        assert_eq!(LangChoice::En.lang(), Some(Lang::En));
    }

    #[test]
    fn language_codes_and_ipv6_preference() {
        assert_eq!((Lang::Zh.code(), Lang::En.code()), ("zh", "en"));
        assert!(Lang::En.prefers_ipv6());
        assert!(!Lang::Zh.prefers_ipv6());
    }
}
