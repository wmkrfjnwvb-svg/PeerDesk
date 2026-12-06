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
    pub pin: &'static str,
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
    pub waiting_frame: &'static str,
    pub close: &'static str,
    pub fps_limit: &'static str,
    pub err_bad_port: &'static str,
    pub err_bad_addr: &'static str,
    pub err_bad_pin: &'static str,
    pub err_bad_server: &'static str,
    pub err_need_target: &'static str,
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
    /// 文字按钮：指纹核对等高级选项。
    pub verify_fingerprint: &'static str,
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
    /// 表头：上次连接。
    pub col_last: &'static str,
    /// 表头：操作。
    pub col_actions: &'static str,
    /// 行里的按钮：文件。
    pub row_files: &'static str,
    /// “更多操作”按钮的名字：`{name}` 是设备或分组的名字。
    pub more_actions: &'static str,
    /// 菜单：加入收藏。
    pub add_favorite: &'static str,
    /// 菜单：取消收藏。
    pub remove_favorite: &'static str,
    /// 菜单：改名。
    pub rename: &'static str,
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
    /// 文件管理页：还没有连接。
    pub files_need_session: &'static str,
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
    /// 粘贴。
    pub term_paste: &'static str,
    /// 右键菜单粘贴时剪贴板里没有文字。
    pub term_paste_empty: &'static str,
    /// 右键菜单粘贴时读不出剪贴板，`{why}` 是系统给的原因。
    pub term_paste_unreadable: &'static str,
    /// 复制好了。
    pub term_copied: &'static str,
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
    /// 设置：远程终端。
    pub section_terminal: &'static str,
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
    pub brand_site: &'static str,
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
    /// 检查结果：有新版本，点了打开下载页。
    pub update_available: &'static str,
    /// 检查失败。
    pub update_failed: &'static str,
    /// GitHub 返回 404：还没发布。
    pub update_no_release: &'static str,
    /// 没有 curl。
    pub update_no_curl: &'static str,
    /// 回复里找不到版本号。
    pub update_bad_reply: &'static str,
    /// 更多菜单：官网。
    pub website: &'static str,
    /// 首页标题。
    pub home_title: &'static str,
    /// 这台电脑卡片的说明。
    pub home_this_hint: &'static str,
    /// 密码说明。
    pub home_password_note: &'static str,
    /// 右卡标题。
    pub home_connect_title: &'static str,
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
    /// 搜索框的无障碍名称。
    pub recent_search_label: &'static str,
    /// 筛选。
    pub recent_filter_all: &'static str,
    /// 筛选。
    pub recent_filter_online: &'static str,
    /// 筛选：离线和状态未知。
    pub recent_filter_offline: &'static str,
    /// 清空历史。
    pub recent_clear: &'static str,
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
    /// 设备页标题。
    pub devices_title: &'static str,
    /// 传输页标题。
    pub transfers_title: &'static str,
    /// 侧栏徽标的无障碍名称。
    pub transfers_count: &'static str,
    /// 传输窗口和传输页的标题。
    pub xfer_title: &'static str,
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
    pub xfer_empty: &'static str,
    /// 传输窗口的关闭按钮。
    pub xfer_close: &'static str,
    /// 文件通道连接失败。
    pub xfer_why_ended: &'static str,
    /// 对方不支持。
    pub xfer_why_old: &'static str,
    /// 连接超时。
    pub xfer_why_timeout: &'static str,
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
    /// 传完后请对方放进剪贴板。
    pub xfer_placing: &'static str,
    /// 有失败或取消的任务。
    pub xfer_not_placed: &'static str,
    /// 完成状态的说明。
    pub xfer_placed_note: &'static str,
    /// 点了才给对方发一次粘贴键。
    pub xfer_paste_remote: &'static str,
    /// 要暂存文件夹失败。
    pub xfer_why_stage: &'static str,
    /// 放进剪贴板失败。
    pub xfer_why_place: &'static str,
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
    pin: "核对指纹（可选）",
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
    d_picture: "画面",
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
    waiting_frame: "等待第一帧画面…",
    close: "关闭",
    fps_limit: "帧率上限",
    err_bad_port: "端口必须是 1 到 65535 之间的数字",
    err_bad_addr: "地址的格式应当是 IP:端口，例如 192.168.1.20:4433",
    err_bad_pin: "指纹应当是 64 个十六进制字符（可以从对方界面上复制）",
    err_bad_server: "服务器地址的格式应当是 IP:端口",
    err_need_target: "请输入设备码或地址",
    device_code: "设备码",
    save: "保存",
    saved: "服务器设置已保存",
    open_logs: "打开日志文件夹",
    diag_records: "连接记录",
    diag_records_hint: "每次连接在本机记下一份小记录（延迟、码率、帧率、丢包等数字），用来改进连接质量。不记画面、键盘鼠标内容、地址、设备码和电脑名。只存在本机的 records 文件夹里，最近 20 次或 200 MB。",
    font_fallback_missing:
        "系统里没找到中文字体，文件名里的生僻字会显示成方框。装上思源黑体（Linux 上是 fonts-noto-cjk 包）再重新打开程序。",
    this_pc: "这台电脑",
    allow_incoming: "允许别人连接",
    badge_waiting: "等别人连接",
    hint_waiting: "把设备码和密码告诉对方。每次会话结束后可以换一个密码。",
    hint_host_off: "现在别人连不进来。打开右上角的开关就能恢复。",
    hint_starting: "正在准备，几秒钟就好。",
    hint_bad_server: "自己的服务器地址填得不对，所以没有设备码。同一网络里的电脑可以用 IP 地址连过来。",
    hint_need_permission: "系统还没授权屏幕和输入，开不了。按上面的提示完成授权。",
    hint_handshaking: "有人正在输入密码。",
    hint_controlled: "对方现在能看到屏幕、操作键盘和鼠标。",
    go_settings: "去设置",
    connect_heading: "连接另一台电脑",
    send_files: "传文件",
    verify_fingerprint: "核对指纹",
    connecting_to: "正在连接 {target}",
    connect_failed: "没连上 {target}：",
    cancel: "取消",
    retry: "重试",
    tab_recent: "最近",
    tab_favorites: "收藏",
    tab_groups: "分组",
    tab_network: "同一网络",
    col_name: "名称",
    col_last: "上次连接",
    col_actions: "操作",
    row_files: "文件",
    more_actions: "更多操作：{name}",
    add_favorite: "加入收藏",
    remove_favorite: "取消收藏",
    rename: "改名",
    move_to_group: "移到分组…",
    ungrouped: "未分组",
    new_group: "新建分组",
    new_subgroup: "新建下级分组",
    delete_group: "删除分组",
    copy_address: "复制设备码",
    forget_device: "删除这条记录",
    group_deleted: "分组已删除，里面的设备回到“未分组”",
    group_name_hint: "分组名称，按回车保存",
    device_name_hint: "给这台设备起个名字，按回车保存",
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
    files_need_session: "还没有可用的连接。在“设备”里点一台电脑的“文件”，就会连上并打开它的文件管理（不弹远程画面）。",
    open_files: "打开文件管理",
    copy_password: "复制密码",
    network_check: "网络体检（NAT、路由器、服务器、IPv6、端口映射）",
    reconnecting: "网络重连中，正在切换到其他通道",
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
    remember_password: "记住密码（加密保存在本机）",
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
    details: "详情",
    section_network: "网络",
    section_general: "通用",
    section_about: "关于",
    language: "语言",
    version: "版本",
    no_recent: "还没有连接过的设备。连接一次后会出现在这里。",
    shortcuts: "快捷键",
    collapse: "收起工具条",
    expand: "展开工具条",
    lan_addresses: "局域网地址",
    host_off_hint: "开启后，别人可以用设备码连接这台电脑",
    unattended: "无人值守",
    unattended_hint: "系统服务在运行：锁屏和登录界面也能远程。连接用管理员设置的无人值守密码。",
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
    original_size: "原始大小（1:1，最清楚）；再点一下铺满窗口",
    err_identity: "无法读取或创建本机身份",
    warn_unpinned: "没有核对指纹：无法确认连到的是你的设备",
    tray_open: "打开 PeerDesk",
    tray_disconnect: "断开连接",
    tray_quit: "退出 PeerDesk",
    tray_tip_idle: "PeerDesk：没有人连接",
    tray_tip_active: "PeerDesk：有人正在连接这台电脑",
    tray_hint: "PeerDesk 还在后台运行，这台电脑仍可被连接。从托盘（菜单栏）图标可以打开窗口或退出。",
    tray_unavailable: "这个桌面没有系统托盘，关闭窗口会退出 PeerDesk（被控也会停止）。",
    autostart_label: "开机自启，被杀或崩溃后自动恢复",
    autostart_hint: "从托盘选“退出”才会真正退出，不会被自动拉起。",
    autostart_on: "已开启开机自启和自动恢复",
    autostart_off: "已关闭开机自启和自动恢复",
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
    term_paste: "粘贴",
    term_paste_empty: "没有可粘贴的：剪贴板里没有文字",
    term_paste_unreadable: "粘贴失败：{why}",
    term_copied: "已复制",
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
    section_terminal: "远程终端",
    allow_terminal: "允许远程终端",
    allow_terminal_hint: "打开后，连上这台电脑的人可以用你的账户运行任何命令（等于把你的 shell 交给对方）。只在信任对方时打开；关掉会立刻结束所有终端会话。",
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
    allow_power_hint: "默认打开：能完全控制这台电脑的人本来就能从开始菜单重启它。关掉后，对方的重启、关机请求会被拒绝并说明原因。只能看的连接始终不能重启、关机。",
    power_notice_restart: "对方（{who}）正在重启这台电脑，几秒后开始。",
    power_notice_shutdown: "对方（{who}）正在关闭这台电脑，几秒后开始。",
    nav_start: "首页",
    nav_transfers: "传输",
    lang_short_auto: "自动",
    lang_short_zh: "中文",
    lang_short_en: "English",
    lang_menu_zh: "简体中文",
    lang_menu_en: "English",
    brand_site: "{version} · 官网",
    open_website_tip: "用浏览器打开 PeerDesk 官网",
    more_menu: "更多",
    check_update: "检查更新",
    update_checking: "正在检查…",
    update_latest: "已是最新版本 {version}",
    update_available: "有新版本 {version} · 下载",
    update_failed: "连不上更新服务器：{why}",
    update_no_release: "项目还没有发布正式版本",
    update_no_curl: "找不到系统自带的下载工具 curl",
    update_bad_reply: "更新服务器的回复看不懂",
    website: "官网",
    home_title: "首页",
    home_this_hint: "把设备码和密码告诉对方，对方就能连接这台电脑。",
    home_password_note: "密码重启后不变，点刷新才换；换了以后旧密码马上失效，已经连着的会话不受影响。",
    home_connect_title: "连接远程电脑",
    home_code_or_addr: "设备码或地址",
    home_password_hint: "对方信任这台电脑时可不填",
    remote_control: "远程控制",
    recent_title: "最近连接",
    recent_count: "{n} 台",
    recent_count_of: "{shown} / {total} 台",
    recent_search_hint: "搜索名字、设备码、IP",
    recent_search_label: "搜索最近连接",
    recent_filter_all: "全部",
    recent_filter_online: "在线",
    recent_filter_offline: "不在线",
    recent_clear: "清空",
    recent_cleared: "已清空最近连接",
    undo: "撤销",
    recent_remove_tip: "从最近连接中删除（不会删除设备）",
    recent_empty_title: "还没有连接记录",
    recent_empty_body: "输入对方的设备码开始第一次连接",
    recent_no_match: "没有符合条件的记录",
    recent_clear_filters: "清除搜索和筛选",
    recent_read_failed: "最近连接读取失败：{why}",
    recent_last: "上次连接 {ago}",
    presence_checking: "检查中",
    view_reason: "查看原因",
    kind_ip: "IP 地址",
    kind_code: "设备码",
    devices_title: "设备",
    transfers_title: "传输",
    transfers_count: "{n} 个进行中",
    xfer_title: "传输",
    xfer_paste_head: "正在把 {n} 个文件粘贴到 {name}",
    xfer_pasted_head: "{n} 个文件已放进「{name}」的剪贴板",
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
    xfer_empty: "没有传输任务。把文件拖进文件管理窗口，或在远程画面里粘贴文件。",
    xfer_close: "关闭",
    xfer_why_ended: "连不上 {name} 的文件通道：{why}",
    xfer_why_old: "{name} 的 PeerDesk 版本太旧，不支持文件传输。请把对方升级到最新版后重试。",
    xfer_why_timeout: "等了 {secs} 秒，还没连上 {name} 的文件通道。请确认对方在线、网络通畅后重新粘贴。",
    xfer_big_note: "文件超过 20 MB，剪贴板同步带不动：改走文件通道传到对方电脑，传完放进对方的剪贴板。",
    close_xfer_title: "还有 {n} 个文件正在传输",
    close_xfer_body: "继续在后台传吗？关闭窗口后传输会在后台继续，可以在主窗口“传输”里看进度。",
    close_xfer_keep: "继续在后台传",
    close_xfer_stop: "结束传输并关闭",
    close_xfer_back: "取消",
    xfer_placing: "正在把 {n} 个文件放进「{name}」的剪贴板…",
    xfer_not_placed: "有文件没传完或没传成，没有放进「{name}」的剪贴板",
    xfer_placed_note: "已放进「{name}」的剪贴板。在对方电脑上粘贴到想放的位置（{key}，按对方系统）。",
    xfer_paste_remote: "在对方电脑上粘贴",
    xfer_why_stage: "连上了，但没能在 {name} 上建暂存文件夹：{why}。请确认对方磁盘有空间，再重新粘贴。",
    xfer_why_place: "文件传完了，但没能放进 {name} 的剪贴板：{why}。可以在对方的“下载”或临时文件夹里找到，或重新粘贴。",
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
    pin: "Pin fingerprint (optional)",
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
    d_picture: "Picture",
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
    waiting_frame: "Waiting for the first frame…",
    close: "Close",
    fps_limit: "Max fps",
    err_bad_port: "The port must be a number from 1 to 65535",
    err_bad_addr: "Use the form IP:port, for example 192.168.1.20:4433",
    err_bad_pin: "A fingerprint is 64 hex characters (copy it from the other device)",
    err_bad_server: "Use the form IP:port for the server",
    err_need_target: "Enter the other device's code or address",
    device_code: "Device code",
    save: "Save",
    saved: "Server settings saved",
    open_logs: "Open log folder",
    diag_records: "Diagnostic records",
    diag_records_hint: "Keeps a small record of each connection on this computer (latency, bitrate, frame rate, packet loss and similar numbers) to help improve connection quality. It never contains the screen, keyboard or mouse content, addresses, device codes or the computer name. Stored only in the records folder here: the last 20 sessions or 200 MB.",
    font_fallback_missing:
        "No system CJK font was found, so rare characters in file names show as boxes. Install Noto Sans CJK (fonts-noto-cjk on Linux), then reopen the app.",
    this_pc: "This computer",
    allow_incoming: "Allow incoming connections",
    badge_waiting: "Ready for connections",
    hint_waiting: "Share the code and password with the other person. You can change the password after each session.",
    hint_host_off: "Nobody can connect right now. Turn the switch back on to allow it.",
    hint_starting: "Getting ready. This takes a few seconds.",
    hint_bad_server: "Your own server address is not valid, so there is no device code. Computers on the same network can connect by IP address.",
    hint_need_permission: "The system has not granted screen and input access yet. Follow the steps above.",
    hint_handshaking: "Someone is entering the password.",
    hint_controlled: "The other person can see the screen and use the keyboard and mouse.",
    go_settings: "Open settings",
    connect_heading: "Connect to another computer",
    send_files: "Send files",
    verify_fingerprint: "Verify fingerprint",
    connecting_to: "Connecting to {target}",
    connect_failed: "Could not connect to {target}: ",
    cancel: "Cancel",
    retry: "Try again",
    tab_recent: "Recent",
    tab_favorites: "Favorites",
    tab_groups: "Groups",
    tab_network: "Same network",
    col_name: "Name",
    col_last: "Last connected",
    col_actions: "Actions",
    row_files: "Files",
    more_actions: "More actions: {name}",
    add_favorite: "Add to favorites",
    remove_favorite: "Remove from favorites",
    rename: "Rename",
    move_to_group: "Move to group…",
    ungrouped: "Ungrouped",
    new_group: "New group",
    new_subgroup: "New subgroup",
    delete_group: "Delete group",
    copy_address: "Copy device code",
    forget_device: "Remove this device",
    group_deleted: "Group deleted. Its devices are now under Ungrouped",
    group_name_hint: "Group name, press Enter to save",
    device_name_hint: "Name this device, press Enter to save",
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
    err_name_long: "The name is too long ({n} characters at most)",
    err_group_duplicate: "A group with this name already exists here. Pick another name",
    err_group_deep: "Groups can be nested {n} levels at most",
    err_gone: "This item no longer exists. It may have just been deleted",
    err_book_save: "The device list could not be saved: ",
    nat_easy: "This network supports direct connections",
    nat_hard: "Direct connections are hard on this network; relay may be used",
    files_need_session: "No connection yet. Under Devices, click Files on a computer to connect and open its file manager (no remote-view window).",
    open_files: "Open file manager",
    copy_password: "Copy password",
    network_check: "Network check (NAT, router, server, IPv6, port mapping)",
    reconnecting: "Network lost, reconnecting through another channel",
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
    remember_password: "Remember password (encrypted on this computer)",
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
    details: "Details",
    section_network: "Network",
    section_general: "General",
    section_about: "About",
    language: "Language",
    version: "Version",
    no_recent: "No devices yet. Devices you connect to will appear here.",
    shortcuts: "Shortcuts",
    collapse: "Hide toolbar",
    expand: "Show toolbar",
    lan_addresses: "LAN addresses",
    host_off_hint: "Turn on to let others connect to this computer",
    unattended: "Unattended",
    unattended_hint: "The system service is running: the lock and sign-in screens can be controlled too. Connect with the unattended password set by the administrator.",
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
    original_size: "Original size (1:1, sharpest); click again to fill the window",
    err_identity: "Cannot read or create this device's identity",
    warn_unpinned: "Fingerprint not pinned: cannot confirm this is your device",
    tray_open: "Open PeerDesk",
    tray_disconnect: "Disconnect",
    tray_quit: "Quit PeerDesk",
    tray_tip_idle: "PeerDesk: nobody connected",
    tray_tip_active: "PeerDesk: someone is connected to this computer",
    tray_hint: "PeerDesk is still running in the background and this computer can still be reached. Use the tray (menu bar) icon to open the window or quit.",
    tray_unavailable: "This desktop has no system tray, so closing the window quits PeerDesk (and stops hosting).",
    autostart_label: "Start at login and restart automatically after a crash or kill",
    autostart_hint: "Quitting from the tray really quits, and it is not restarted.",
    autostart_on: "Start at login and auto-restart are on",
    autostart_off: "Start at login and auto-restart are off",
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
    term_paste: "Paste",
    term_paste_empty: "Nothing to paste: the clipboard has no text",
    term_paste_unreadable: "Paste failed: {why}",
    term_copied: "Copied",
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
    section_terminal: "Remote terminal",
    allow_terminal: "Allow remote terminal",
    allow_terminal_hint: "When on, whoever connects to this computer can run any command as your user account (it is your shell). Turn it on only for people you trust; turning it off ends every terminal session at once.",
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
    allow_power_hint: "On by default: anyone with full control can already restart this computer from the Start menu. When off, restart and shutdown requests are refused with a reason. View-only connections can never restart or shut down.",
    power_notice_restart: "The other side ({who}) is restarting this computer in a few seconds.",
    power_notice_shutdown: "The other side ({who}) is shutting this computer down in a few seconds.",
    nav_start: "Home",
    nav_transfers: "Transfers",
    lang_short_auto: "Auto",
    lang_short_zh: "中文",
    lang_short_en: "English",
    lang_menu_zh: "简体中文",
    lang_menu_en: "English",
    brand_site: "{version} · Website",
    open_website_tip: "Open the PeerDesk website in your browser",
    more_menu: "More",
    check_update: "Check for updates",
    update_checking: "Checking…",
    update_latest: "You have the latest version, {version}",
    update_available: "New version {version} · Download",
    update_failed: "Cannot reach the update server: {why}",
    update_no_release: "No release has been published yet",
    update_no_curl: "The system download tool curl was not found",
    update_bad_reply: "The update server sent a reply we cannot read",
    website: "Website",
    home_title: "Home",
    home_this_hint: "Give the device code and password to the other person and they can connect to this computer.",
    home_password_note: "The password stays the same after a restart; refresh it to change it. The old one stops working at once, but sessions already connected are not affected.",
    home_connect_title: "Connect to a remote computer",
    home_code_or_addr: "Device code or address",
    home_password_hint: "Leave empty if that computer trusts this one",
    remote_control: "Remote control",
    recent_title: "Recent connections",
    recent_count: "{n} devices",
    recent_count_of: "{shown} of {total} devices",
    recent_search_hint: "Search name, code or IP",
    recent_search_label: "Search recent connections",
    recent_filter_all: "All",
    recent_filter_online: "Online",
    recent_filter_offline: "Not online",
    recent_clear: "Clear",
    recent_cleared: "Recent connections cleared",
    undo: "Undo",
    recent_remove_tip: "Remove from recent connections (the device is kept)",
    recent_empty_title: "No connections yet",
    recent_empty_body: "Enter the other computer's device code to connect for the first time",
    recent_no_match: "Nothing matches",
    recent_clear_filters: "Clear search and filter",
    recent_read_failed: "Could not read recent connections: {why}",
    recent_last: "Last connected {ago}",
    presence_checking: "Checking",
    view_reason: "See why",
    kind_ip: "IP address",
    kind_code: "Device code",
    devices_title: "Devices",
    transfers_title: "Transfers",
    transfers_count: "{n} in progress",
    xfer_title: "Transfers",
    xfer_paste_head: "Pasting {n} files to {name}",
    xfer_pasted_head: "{n} files are on the clipboard of {name}",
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
    xfer_empty: "No transfers. Drag files into the file manager, or paste files in the remote view.",
    xfer_close: "Close",
    xfer_why_ended: "Cannot reach the file channel of {name}: {why}",
    xfer_why_old: "The PeerDesk on {name} is too old for file transfer. Update it and try again.",
    xfer_why_timeout: "Waited {secs} s but the file channel to {name} is not up. Check that it is online, then paste again.",
    xfer_big_note: "Over 20 MB, too big for clipboard sync: sent through the file channel, then put on the other computer's clipboard.",
    close_xfer_title: "{n} files are still transferring",
    close_xfer_body: "Keep transferring in the background? Transfers continue after the window closes; see them under Transfers in the main window.",
    close_xfer_keep: "Keep transferring in background",
    close_xfer_stop: "Stop transfers and close",
    close_xfer_back: "Cancel",
    xfer_placing: "Putting {n} files on the clipboard of {name}…",
    xfer_not_placed: "Some files did not finish, so nothing was put on the clipboard of {name}",
    xfer_placed_note: "On the clipboard of {name}. Paste where you want the files on that computer ({key}, by its system).",
    xfer_paste_remote: "Paste on the remote computer",
    xfer_why_stage: "Connected, but could not create a staging folder on {name}: {why}. Check its disk space and paste again.",
    xfer_why_place: "The files arrived, but could not be put on the clipboard of {name}: {why}. Paste again to retry.",
    xfer_and_more: "{first} and {n} more",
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
