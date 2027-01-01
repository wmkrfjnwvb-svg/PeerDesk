//! 桌面工作区。云白采用蓝色标识可用操作和选中项，绿、琥珀、红表示连接状态。
//! 共享控件、菜单与独立工具窗口使用同一组文字和表面色。

//! 令牌用 Rust 常量，不用数据文件：编译期检查，没有解析失败这条路（业内也有放进 RON/JSON 再热加载的，
//! 例如 Rerun；我们的体量用不上热加载）。深色主题设计稿没有画，按同样的角色配了一套，
//! 文字和底色的对比度由测试保证不低于 4.5:1。图标用 Phosphor（MIT）。

use eframe::egui::{
    self, epaint::MarginF32, epaint::Shadow, Align, Color32, CornerRadius, FontFamily, FontId,
    Frame, Layout, Margin, Painter, Pos2, Response, RichText, Sense, Stroke, StrokeKind, Theme, Ui,
    Vec2, Visuals, WidgetInfo, WidgetType,
};

use super::fonts;

/// 声明界面用到的图标：只有这里点名的图标才打进程序（字体子集由 `scripts/build-fonts.py`
/// 按这份清单生成，测试检查子集里确实都有）。用到新图标时加在这里，再重新生成字体。
macro_rules! icons {
    ($($name:ident),* $(,)?) => {
        /// 图标（Phosphor Regular 的字形，当文字画）。
        pub mod icon {
            $(pub use egui_phosphor::regular::$name;)*
            /// 清单里的全部图标。
            pub const ALL: &[&str] = &[$($name),*];
        }
    };
}

icons! {
    APPLE_LOGO, ARROWS_CLOCKWISE, ARROWS_LEFT_RIGHT, ARROW_SQUARE_OUT, CIRCLE_HALF, GLOBE, HOUSE,
    MAGNIFYING_GLASS, MOON, SUN, ARROW_COUNTER_CLOCKWISE, ARROW_LINE_UP, ARROW_RIGHT, ARROW_UP,
    CARET_DOWN, CARET_LEFT, CARET_RIGHT, CARET_UP, CHART_BAR, CHECK, CHECK_CIRCLE, CIRCLE, CLOCK_COUNTER_CLOCKWISE, COPY,
    CORNERS_IN, CORNERS_OUT, CURSOR_CLICK, DESKTOP, DESKTOP_TOWER, DOTS_SIX_VERTICAL,
    DOWNLOAD_SIMPLE, EYE, EYE_SLASH, FILE, FILE_PLUS, FOLDER, FOLDER_OPEN, FOLDER_PLUS, GEAR_SIX,
    HAND_EYE, INFO, KEYBOARD, LINK, LINUX_LOGO, LOCK_SIMPLE, MONITOR, NUMBER_SQUARE_ONE,
    PHONE_DISCONNECT, PLUG, PLUS, POWER, SHIELD_WARNING, STAR, DOTS_THREE, SLIDERS_HORIZONTAL, SPEAKER_HIGH, SPEAKER_SLASH,
    TERMINAL_WINDOW, TRASH, UPLOAD_SIMPLE, WARNING, WIFI_HIGH, WINDOWS_LOGO, X, X_CIRCLE,
}

/// 间距（逻辑像素）。名字就是数值，只用这一档尺度里的数。
pub mod space {
    /// 2：紧挨着的两行字之间。
    pub const S2: f32 = 2.0;
    /// 4：导航项之间、图标和它的说明之间。
    pub const S4: f32 = 4.0;
    /// 6：标签和它下面的值、一排小按钮之间。
    pub const S6: f32 = 6.0;
    /// 8：默认的控件间距。
    pub const S8: f32 = 8.0;
    /// 10：图标和文字、表单里的控件之间。
    pub const S10: f32 = 10.0;
    /// 12：标题和内容之间。
    pub const S12: f32 = 12.0;
    /// 14：按钮左右的内边距、面板标题栏的内边距。
    pub const S14: f32 = 14.0;
    /// 16：表格单元格左右的内边距。
    pub const S16: f32 = 16.0;
    /// 20：大按钮左右的内边距、侧边栏上下的内边距。
    pub const S20: f32 = 20.0;
    /// 24：面板上下的内边距。
    pub const S24: f32 = 24.0;
    /// 28：面板左右的内边距。
    pub const S28: f32 = 28.0;
    /// 36：页面上下的内边距、页面里大段之间。
    pub const S36: f32 = 36.0;
    /// 44：页面左右的内边距。
    pub const S44: f32 = 44.0;
    /// 48：面板里并排的几组内容之间。
    pub const S48: f32 = 48.0;
}

/// 圆角。只有两档，外加胶囊。
pub mod radius {
    /// 控件：按钮、输入框、导航项、菜单项。
    pub const CONTROL: f32 = 8.0;
    /// 面板：承载内容的白底区域、浮层。
    pub const PANEL: f32 = 14.0;
    /// 胶囊：状态标签、进度条。
    pub const PILL: f32 = 255.0;
    /// 套在一排控件外面的槽（分段选择）：控件圆角加上槽的留边，看起来同心。不算第三档。
    pub const TRACK: f32 = CONTROL + super::size::TRACK_INSET;
}

/// 字号。
pub mod font {
    /// 12：角标、表头旁的补充说明。
    pub const CAPTION: f32 = 12.0;
    /// 13：次要说明、表头、小按钮。
    pub const SMALL: f32 = 13.0;
    /// 14：正文、按钮。
    pub const BODY: f32 = 14.0;
    /// 16：小标题、大输入框里的字。
    pub const SUBTITLE: f32 = 16.0;
    /// 18：页面里的分段大标题（比页面标题小一档、比面板小标题大一档）。
    pub const HEADING: f32 = 18.0;
    /// 20：页面标题。
    pub const TITLE: f32 = 20.0;
    /// 24：密码。
    pub const SECRET: f32 = 24.0;
    /// 30：窄窗口里的设备码。
    pub const CODE_COMPACT: f32 = 30.0;
    /// 40：设备码（界面的主角）。
    pub const CODE: f32 = 40.0;
    /// 18：导航和按钮里的图标。
    pub const ICON: f32 = 18.0;
    /// 22：品牌标记、提示条里的图标。
    pub const ICON_LARGE: f32 = 22.0;
    /// 36：空状态的大图标。
    pub const ICON_HERO: f32 = 36.0;
    /// 设备码的字距（占字号的比例）：三位一组更好认。
    pub const CODE_TRACKING: f32 = 0.04;
    /// 密码的字距（占字号的比例）。
    pub const SECRET_TRACKING: f32 = 0.08;
}

/// 控件尺寸。
pub mod size {
    /// 大控件的高度：连接表单的输入框和按钮、设备码旁的图标按钮（也是最小点击区域）。
    pub const CONTROL_LARGE: f32 = 44.0;
    /// 普通控件的高度：表格行里的按钮、工具栏按钮。
    pub const CONTROL: f32 = 36.0;
    /// 小控件的高度：行内的文字按钮。
    pub const CONTROL_SMALL: f32 = 32.0;
    /// 分段选择里每一段的高度。
    pub const SEGMENT: f32 = 30.0;
    /// 分段选择的槽比里面的段大出的一圈。
    pub const TRACK_INSET: f32 = 3.0;
    /// 导航项的高度。
    pub const NAV_ITEM: f32 = 38.0;
    /// 窗口顶栏高度，含拖动区和窗口操作。
    pub const TITLE_BAR: f32 = 48.0;
    /// 状态圆点的直径。
    pub const DOT: f32 = 8.0;
    /// 细线、边框。
    pub const LINE: f32 = 1.0;
    /// 空心圆点（离线）的线宽。
    pub const DOT_RING: f32 = 1.5;
    /// 强调的边框（当前面板、键盘焦点）。
    pub const LINE_STRONG: f32 = 2.0;
    /// 开关的宽和高。
    pub const TOGGLE: [f32; 2] = [36.0, 20.0];
    /// 开关里的圆钮离边的距离。
    pub const TOGGLE_INSET: f32 = 3.0;
    /// 设备行、最近连接的行高（两行文字）。
    pub const DEVICE_ROW: f32 = 68.0;
    /// 普通输入框的默认宽度。
    pub const INPUT_WIDTH: f32 = 240.0;
}

/// 动画时长（秒）。
pub mod motion {
    /// 悬停、开关这类状态变化。
    pub const FAST: f32 = 0.14;
}

/// 字重。egui 没有字重的概念，每个字重是一个字体族（见 `fonts.rs`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// 400：正文。
    Regular,
    /// 500：导航、名称、状态标签、表头。
    Medium,
    /// 600：标题、主按钮、设备码。
    Semibold,
}

impl Weight {
    /// 这个字重对应的字体族。
    #[must_use]
    pub fn family(self) -> FontFamily {
        match self {
            Self::Regular => FontFamily::Proportional,
            Self::Medium => FontFamily::Name(fonts::MEDIUM.into()),
            Self::Semibold => FontFamily::Name(fonts::SEMIBOLD.into()),
        }
    }
}

/// 指定字号和字重的字体。
#[must_use]
pub fn font_id(size: f32, weight: Weight) -> FontId {
    FontId::new(size, weight.family())
}

/// 指定字号和字重的文字。
#[must_use]
pub fn text(text: impl Into<String>, size: f32, weight: Weight) -> RichText {
    RichText::new(text).font(font_id(size, weight))
}

/// 连接状态。界面上只有它有颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// P2P（绿色）：也用于“在线”“就绪”。
    Direct,
    /// 中继（琥珀）：能用，但绕路或者需要留意。
    Relay,
    /// 出问题（红）。
    Problem,
    /// 没有连接（灰）：关闭、离线、等待。
    Idle,
}

/// 一种连接状态的三个颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalColors {
    /// 圆点、图标、细线。
    pub solid: Color32,
    /// 状态标签和提示条的浅底。
    pub soft: Color32,
    /// 浅底上的文字。
    pub text: Color32,
}

/// 一套配色，按角色命名。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// 是否深色。
    pub dark: bool,
    /// 底：窗口背景。
    pub bg: Color32,
    /// 侧栏与本机凭据区。
    pub nav: Color32,
    /// 面：侧边栏、面板、输入框、菜单。
    pub surface: Color32,
    /// 墨：正文、标题、主按钮的底。
    pub ink: Color32,
    /// 墨色底上的字（主按钮的文字）。
    pub on_ink: Color32,
    /// 次要文字：说明、表头、没选中的导航项。
    pub muted: Color32,
    /// 不能点的控件上的字。
    pub disabled: Color32,
    /// 线：面板边框、分隔线。
    pub line: Color32,
    /// 重一点的线：输入框的边框。
    pub line_strong: Color32,
    /// 轻一点的线：表格行之间。
    pub line_soft: Color32,
    /// 选中的导航项、鼠标停留的按钮和菜单项的底。
    pub hover: Color32,
    /// 鼠标停留的表格行的底。
    pub row_hover: Color32,
    /// 槽：分段选择、进度条、开关关着时的底。
    pub track: Color32,
    /// 主色（科技蓝）：主按钮底、选中的导航项和分段、进度、链接。`solid` 配 `on_accent` 的字，
    /// `soft` 是选中行、徽标的浅底，`text` 是浅底上和白底上的蓝字。
    pub accent: SignalColors,
    /// 主色底上的字。
    pub on_accent: Color32,
    /// 键盘焦点环（2 px）。
    pub ring: Color32,
    /// 直连、在线、成功（绿）。
    pub direct: SignalColors,
    /// 中继。
    pub relay: SignalColors,
    /// 出问题。
    pub problem: SignalColors,
    /// 没有连接。
    pub idle: SignalColors,
    /// 危险操作按钮（结束、断开）的底，上面用白字。
    pub danger_fill: Color32,
    /// 浮层（菜单、提示）的阴影。
    pub shadow: Color32,
}

/// 危险操作按钮上的字（两套配色都是白色）。
pub const ON_DANGER: Color32 = Color32::WHITE;

impl Palette {
    /// 浅色（设计稿）。
    pub const LIGHT: Self = Self {
        dark: false,
        bg: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        nav: Color32::from_rgb(0xF6, 0xF7, 0xF9),
        surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        ink: Color32::from_rgb(0x18, 0x1B, 0x23),
        on_ink: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        muted: Color32::from_rgb(0x61, 0x6D, 0x80),
        disabled: Color32::from_rgb(0x77, 0x81, 0x93),
        line: Color32::from_rgb(0xE5, 0xE8, 0xEE),
        line_strong: Color32::from_rgb(0xD8, 0xDC, 0xE3),
        line_soft: Color32::from_rgb(0xEE, 0xF0, 0xF5),
        hover: Color32::from_rgb(0xF2, 0xF6, 0xFF),
        row_hover: Color32::from_rgb(0xF5, 0xF7, 0xFA),
        track: Color32::from_rgb(0xF2, 0xF4, 0xF8),
        accent: SignalColors {
            solid: Color32::from_rgb(0x25, 0x59, 0xDF),
            soft: Color32::from_rgb(0xEA, 0xF0, 0xFF),
            text: Color32::from_rgb(0x25, 0x59, 0xDF),
        },
        on_accent: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        ring: Color32::from_rgb(0x25, 0x59, 0xDF),
        direct: SignalColors {
            solid: Color32::from_rgb(0x26, 0x96, 0x57),
            soft: Color32::from_rgb(0xE7, 0xF6, 0xEC),
            text: Color32::from_rgb(0x17, 0x69, 0x38),
        },
        relay: SignalColors {
            solid: Color32::from_rgb(0xBC, 0x6A, 0x12),
            soft: Color32::from_rgb(0xFF, 0xF3, 0xDB),
            text: Color32::from_rgb(0x92, 0x51, 0x03),
        },
        problem: SignalColors {
            solid: Color32::from_rgb(0xD3, 0x34, 0x36),
            soft: Color32::from_rgb(0xFF, 0xF0, 0xF0),
            text: Color32::from_rgb(0xB6, 0x2E, 0x32),
        },
        idle: SignalColors {
            solid: Color32::from_rgb(0x77, 0x81, 0x93),
            soft: Color32::from_rgb(0xEE, 0xF1, 0xF6),
            text: Color32::from_rgb(0x58, 0x64, 0x77),
        },
        danger_fill: Color32::from_rgb(0xCD, 0x30, 0x33),
        // 设计稿：rgba(21, 24, 29, 0.14)，这里是预乘后的值
        shadow: Color32::from_rgba_premultiplied(3, 3, 4, 36),
    };

    /// 深色。保留与浅色相同的层次，按钮底与选中状态的文字使用不同亮度。
    pub const DARK: Self = Self {
        dark: true,
        bg: Color32::from_rgb(0x17, 0x19, 0x1E),
        nav: Color32::from_rgb(0x11, 0x13, 0x19),
        surface: Color32::from_rgb(0x1E, 0x21, 0x28),
        ink: Color32::from_rgb(0xF6, 0xF7, 0xFA),
        on_ink: Color32::from_rgb(0x18, 0x1B, 0x23),
        muted: Color32::from_rgb(0xAB, 0xB2, 0xC0),
        disabled: Color32::from_rgb(0x89, 0x94, 0xA7),
        line: Color32::from_rgb(0x30, 0x35, 0x40),
        line_strong: Color32::from_rgb(0x40, 0x46, 0x54),
        line_soft: Color32::from_rgb(0x2C, 0x30, 0x39),
        hover: Color32::from_rgb(0x2D, 0x34, 0x42),
        row_hover: Color32::from_rgb(0x24, 0x28, 0x31),
        track: Color32::from_rgb(0x30, 0x35, 0x40),
        accent: SignalColors {
            solid: Color32::from_rgb(0x8C, 0xAA, 0xFF),
            soft: Color32::from_rgb(0x27, 0x36, 0x5C),
            text: Color32::from_rgb(0x9B, 0xB6, 0xFF),
        },
        on_accent: Color32::from_rgb(0x10, 0x1D, 0x39),
        ring: Color32::from_rgb(0x8C, 0xAA, 0xFF),
        direct: SignalColors {
            solid: Color32::from_rgb(0x68, 0xCD, 0x89),
            soft: Color32::from_rgb(0x19, 0x3B, 0x2A),
            text: Color32::from_rgb(0x8B, 0xE5, 0xA7),
        },
        relay: SignalColors {
            solid: Color32::from_rgb(0xF8, 0xB7, 0x52),
            soft: Color32::from_rgb(0x42, 0x31, 0x17),
            text: Color32::from_rgb(0xFB, 0xC1, 0x7A),
        },
        problem: SignalColors {
            solid: Color32::from_rgb(0xFF, 0x8D, 0x8A),
            soft: Color32::from_rgb(0x49, 0x23, 0x2F),
            text: Color32::from_rgb(0xFF, 0xA1, 0xAC),
        },
        idle: SignalColors {
            solid: Color32::from_rgb(0x8B, 0x9F, 0xB7),
            soft: Color32::from_rgb(0x28, 0x30, 0x40),
            text: Color32::from_rgb(0xAB, 0xB2, 0xC0),
        },
        danger_fill: Color32::from_rgb(0xC0, 0x2F, 0x49),
        shadow: Color32::from_rgba_premultiplied(0, 0, 0, 110),
    };

    /// 当前（跟随系统的浅色/深色）。
    #[must_use]
    pub fn of(ctx: &egui::Context) -> Self {
        match ctx.theme() {
            Theme::Dark => Self::DARK,
            Theme::Light => Self::LIGHT,
        }
    }

    /// 某种连接状态的颜色。
    #[must_use]
    pub const fn signal(&self, signal: Signal) -> SignalColors {
        match signal {
            Signal::Direct => self.direct,
            Signal::Relay => self.relay,
            Signal::Problem => self.problem,
            Signal::Idle => self.idle,
        }
    }

    /// 提示条使用反色底，链接也需要跟着换色。
    pub(super) const fn inverse_link(&self) -> Color32 {
        if self.dark {
            Self::LIGHT.link()
        } else {
            Self::DARK.link()
        }
    }

    /// 文字链接和行内文字按钮（取消、重试）的颜色：操作色。
    #[must_use]
    pub const fn link(&self) -> Color32 {
        self.accent.text
    }
}

/// 两行操作靠右对齐，显隐和换密码时图标留在原位。遮住时只排版圆点。
const PASSWORD_WIDTH: f32 = 144.;
const LOCAL_CODE_WIDTH: f32 = 145.;

fn credential(ui: &mut Ui, width: f32, job: egui::text::LayoutJob) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, size::CONTROL),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.add(egui::Label::new(job).extend());
        },
    );
}

pub(super) fn local_code(ui: &mut Ui, p: &Palette, code: &str) {
    credential(
        ui,
        LOCAL_CODE_WIDTH,
        spaced(
            code,
            font::TITLE,
            Weight::Semibold,
            font::CODE_TRACKING,
            p.ink,
        ),
    );
}

pub(super) fn local_secret(ui: &mut Ui, p: &Palette, shown: &str) {
    credential(
        ui,
        PASSWORD_WIDTH,
        spaced(
            shown,
            font::HEADING,
            Weight::Medium,
            font::SECRET_TRACKING,
            p.ink,
        ),
    );
}

/// 两个颜色的对比度（WCAG 2.x 的相对亮度公式），1 到 21。
#[must_use]
pub fn contrast(a: Color32, b: Color32) -> f32 {
    fn luminance(c: Color32) -> f32 {
        let channel = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// 内边距（左右、上下）。
#[must_use]
pub fn pad(x: f32, y: f32) -> Margin {
    MarginF32::symmetric(x, y).into()
}

/// 某个配色下的 egui 外观。
#[must_use]
pub fn visuals(p: &Palette) -> Visuals {
    let mut v = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    let line = Stroke::new(size::LINE, p.line);
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(size::LINE, p.line);
    v.window_corner_radius = CornerRadius::from(radius::PANEL);
    v.menu_corner_radius = CornerRadius::from(radius::PANEL);
    let shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: p.shadow,
    };
    v.window_shadow = shadow;
    v.popup_shadow = shadow;
    v.extreme_bg_color = p.surface;
    v.faint_bg_color = p.row_hover;
    v.hyperlink_color = p.link();
    v.warn_fg_color = p.relay.text;
    v.error_fg_color = p.problem.text;
    // 选中的文字和选中的选项：主色的浅底蓝字
    v.selection.bg_fill = p.accent.soft;
    // 不用 override_text_color：它会盖过各种状态下的文字颜色。文字颜色按控件状态给。
    v.widgets.noninteractive.bg_stroke = line;
    v.widgets.noninteractive.bg_fill = p.surface;
    v.widgets.noninteractive.weak_bg_fill = p.surface;
    // 操作使用明度变化，只有键盘焦点或输入位置需要明显的轮廓。
    v.widgets.inactive.weak_bg_fill = p.row_hover;
    v.widgets.inactive.bg_fill = p.track;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.weak_bg_fill = p.hover;
    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.active.weak_bg_fill = p.track;
    v.widgets.active.bg_fill = p.track;
    v.widgets.active.bg_stroke = Stroke::new(size::LINE_STRONG, p.ring);
    v.widgets.open.weak_bg_fill = p.hover;
    v.widgets.open.bg_fill = p.hover;
    v.widgets.open.bg_stroke = Stroke::NONE;
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::from(radius::CONTROL);
        w.fg_stroke = Stroke::new(size::LINE, p.ink);
        w.expansion = 0.0;
    }
    v.text_cursor.stroke = Stroke::new(size::LINE_STRONG, p.ink);
    // 键盘焦点：2 px 的焦点环
    v.selection.stroke = Stroke::new(size::LINE_STRONG, p.ring);
    // 能点的东西都显示手形指针
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v
}

/// 外观：跟随系统、浅色、深色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    /// 跟随系统。
    System,
    /// 浅色。
    Light,
    /// 深色。
    Dark,
}

/// 外观设置存在数据目录的这个文件里。
pub const APPEARANCE_FILE: &str = "appearance.txt";

impl Appearance {
    /// 读取保存的外观（没有或读不懂时跟随系统）。
    #[must_use]
    pub fn load(dir: &std::path::Path) -> Self {
        match std::fs::read_to_string(dir.join(APPEARANCE_FILE))
            .unwrap_or_default()
            .trim()
        {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    /// 保存。
    pub fn save(self, dir: &std::path::Path) -> std::io::Result<()> {
        let text = match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        };
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(APPEARANCE_FILE), text)
    }

    /// 应用到界面。
    pub fn apply(self, ctx: &egui::Context) {
        ctx.set_theme(match self {
            Self::System => egui::ThemePreference::System,
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
        });
    }
}

/// 把字体、两套配色、间距和字号装进界面；之后跟随系统的浅色/深色自动切换。
/// 返回字体的安装结果（没找到系统中文字体时，调用方要告诉用户）。
pub fn install(ctx: &egui::Context) -> fonts::Installed {
    let (defs, installed) = fonts::definitions();
    ctx.set_fonts(defs);
    ctx.set_visuals_of(Theme::Light, visuals(&Palette::LIGHT));
    ctx.set_visuals_of(Theme::Dark, visuals(&Palette::DARK));
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::splat(space::S8);
        style.spacing.button_padding = Vec2::new(space::S14, space::S6);
        style.spacing.interact_size.y = size::CONTROL_SMALL;
        style.spacing.text_edit_width = size::INPUT_WIDTH;
        style.spacing.menu_margin = pad(space::S8, space::S8);
        // 滚动条：细的，浮在内容上面，不滚动时不占地方
        style.spacing.scroll = egui::style::ScrollStyle::thin();
        style.animation_time = motion::FAST;
        for (style_name, size, weight) in [
            (egui::TextStyle::Small, font::CAPTION, Weight::Regular),
            (egui::TextStyle::Body, font::BODY, Weight::Regular),
            (egui::TextStyle::Button, font::BODY, Weight::Regular),
            (egui::TextStyle::Monospace, font::BODY, Weight::Regular),
            (egui::TextStyle::Heading, font::TITLE, Weight::Semibold),
        ] {
            style.text_styles.insert(style_name, font_id(size, weight));
        }
    });
    installed
}

/// 让底色和状态标记连续变化，不改变控件尺寸、命中范围或键盘焦点。
/// 初次绘制直接落在目标值；egui 只在插值期间请求额外帧。
pub(super) fn transition(ui: &Ui, id: egui::Id, selected: bool) -> f32 {
    let duration = ui.style().animation_time;
    if duration <= 0.0 {
        return if selected { 1.0 } else { 0.0 };
    }
    // egui 在退出时用 1 - f(1-t)。采用对称曲线，中途反向时保持连续。
    ui.ctx()
        .animate_bool_with_time_and_easing(id, selected, duration, |t| t * t * (3.0 - 2.0 * t))
}

fn set_reduced(ctx: &egui::Context, reduced: bool) {
    ctx.all_styles_mut(|style| {
        style.animation_time = if reduced { 0.0 } else { motion::FAST };
    });
    ctx.clear_animations();
}

const MOTION_FILE: &str = "motion.txt";

pub(super) fn restore_motion(ctx: &egui::Context, dir: &std::path::Path) {
    if std::fs::read_to_string(dir.join(MOTION_FILE)).is_ok_and(|mode| mode.trim() == "reduced") {
        set_reduced(ctx, true);
    }
}

pub(super) fn reduce_motion_option(
    ui: &mut Ui,
    p: &Palette,
    s: &super::i18n::Strings,
    dir: &std::path::Path,
) {
    let mut reduced = ui.ctx().style().animation_time <= 0.0;
    if toggle(ui, p, &mut reduced, s.reduce_motion, true).changed() {
        set_reduced(ui.ctx(), reduced);
        let mode = if reduced { "reduced" } else { "normal" };
        if let Err(e) = std::fs::write(dir.join(MOTION_FILE), mode) {
            log::warn!("Saving motion preference: {e}");
        }
    }
}

/// 设置分组以细线分隔，让各行对齐。
pub(super) fn settings_section(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui)) {
    let rect = Frame::new()
        .inner_margin(pad(space::S12, space::S16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        })
        .response
        .rect;
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(size::LINE, p.line_soft),
    );
}

/// 面板：承载一组内容的白底区域（深色时深灰），细边框、圆角。
pub fn panel<R>(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(size::LINE, p.line))
        .corner_radius(radius::PANEL)
        .inner_margin(pad(space::S24, space::S16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// 提示条：低对比状态底色，里面说清楚发生了什么、怎么办。
pub fn notice<R>(
    ui: &mut Ui,
    p: &Palette,
    signal: Signal,
    add: impl FnOnce(&mut Ui, SignalColors) -> R,
) -> R {
    let colors = p.signal(signal);
    Frame::new()
        .fill(colors.soft)
        .stroke(Stroke::new(
            size::LINE,
            lerp(colors.soft, colors.solid, 0.16),
        ))
        .corner_radius(radius::PANEL)
        .inner_margin(pad(space::S16, space::S12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui, colors)
        })
        .inner
}

/// 一段内容的标题，右侧可以放东西。
/// 先放右侧的东西，标题用剩下的宽度、放不下时截断加省略号（电脑名很长时不压住右侧的状态）。
pub fn section_title(ui: &mut Ui, title: &str, right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            right(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(text(title, font::SUBTITLE, Weight::Semibold)).truncate())
                    .on_hover_text(title);
            });
        });
    });
}

/// 设置分组的整行均可点击，切换时图标和文字保持对齐。
pub fn settings_item(
    ui: &mut Ui,
    p: &Palette,
    glyph: &str,
    title: &str,
    selected: bool,
) -> Response {
    let galley = ui.painter().layout_no_wrap(
        title.into(),
        font_id(
            font::BODY,
            if selected {
                Weight::Semibold
            } else {
                Weight::Medium
            },
        ),
        if selected { p.link() } else { p.muted },
    );
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(galley.size().x + 42., 44.), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, selected, title));
    let hot = transition(ui, response.id.with("tab"), response.hovered());
    let active = transition(ui, response.id.with("active"), selected);
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CONTROL, p.row_hover.gamma_multiply(hot));
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            radius::CONTROL,
            Stroke::new(size::LINE_STRONG, p.ring),
            StrokeKind::Inside,
        );
    }
    let start = rect.left_center();
    let ink = lerp(p.muted, p.accent.text, active);
    painter.text(
        start + Vec2::new(12., 0.),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(font::ICON),
        ink,
    );
    painter.galley(start + Vec2::new(28., -galley.size().y / 2.), galley, ink);
    painter.hline(
        rect.x_range().shrink(4.),
        rect.bottom() - 1.,
        Stroke::new(2.0_f32, p.accent.solid.gamma_multiply(active)),
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// 宽窗口里图标与名称并排，紧凑侧栏仍显示完整名称。
pub(super) fn destination(
    ui: &mut Ui,
    p: &Palette,
    glyph: &str,
    title: &str,
    selected: bool,
    compact: bool,
) -> Response {
    let height = if compact { 58. } else { space::S44 };
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, selected, title));
    let t = transition(ui, response.id.with("chosen"), selected);
    let h = transition(ui, response.id.with("over"), response.hovered());
    let color = lerp(p.muted, p.accent.text, t);
    let weight = if selected {
        Weight::Semibold
    } else {
        Weight::Medium
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 10., p.hover.gamma_multiply(h));
    painter.rect_filled(rect, 10., p.accent.soft.gamma_multiply(t));
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            10.,
            Stroke::new(size::LINE_STRONG, p.ring),
            StrokeKind::Inside,
        );
    }
    let (icon_at, label_at, anchor, font_size) = if compact {
        (
            rect.center() - Vec2::new(0., space::S10),
            rect.center() + Vec2::new(0., space::S12),
            egui::Align2::CENTER_CENTER,
            font::CAPTION,
        )
    } else {
        (
            rect.left_center() + Vec2::new(space::S24, 0.),
            rect.left_center() + Vec2::new(space::S44, 0.),
            egui::Align2::LEFT_CENTER,
            font::BODY,
        )
    };
    painter.text(
        icon_at,
        egui::Align2::CENTER_CENTER,
        glyph,
        font_id(20., Weight::Regular),
        color,
    );
    painter.text(label_at, anchor, title, font_id(font_size, weight), color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// egui 的弹出菜单有独立的默认间距，和标题栏、设备卡片保持同样的点击高度。
pub(super) fn menu_spacing(ui: &mut Ui) {
    let spacing = ui.spacing_mut();
    spacing.button_padding = Vec2::new(space::S10, space::S4);
    spacing.item_spacing.y = space::S2;
    spacing.interact_size.y = size::CONTROL_SMALL;
}

/// 限制提示宽度，给页脚两端的服务状态和外观开关留出空间。
pub(super) fn undo_bar(ui: &mut Ui, p: &Palette, message: &str, action: &str) -> Response {
    Frame::new()
        .fill(p.ink)
        .corner_radius(radius::PILL)
        .inner_margin(pad(space::S16, space::S2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(size::CONTROL_SMALL);
                ui.spacing_mut().item_spacing.x = space::S12;
                ui.spacing_mut().button_padding = Vec2::ZERO;
                let label = text(message, font::SMALL, Weight::Regular).color(p.on_ink);
                ui.allocate_ui(Vec2::new(216., size::CONTROL_SMALL), |ui| {
                    ui.add(egui::Label::new(label).truncate())
                        .on_hover_text(message);
                });
                let undo = egui::Button::new(
                    text(action, font::BODY, Weight::Semibold).color(p.inverse_link()),
                )
                .frame(false)
                .min_size(Vec2::new(space::S36, size::CONTROL_SMALL));
                ui.add(undo)
            })
            .inner
        })
        .inner
}

/// 页面标题。
pub fn page_title(ui: &mut Ui, title: &str) -> Response {
    ui.label(text(title, font::TITLE, Weight::Semibold))
}

/// 次要文字。
pub fn muted(ui: &mut Ui, p: &Palette, content: &str) -> Response {
    ui.label(text(content, font::SMALL, Weight::Regular).color(p.muted))
}

/// 开关。`label` 给读屏软件念（开关旁边显示的文字由调用方自己放）。返回值在切换时 `changed()`。
pub fn toggle(ui: &mut Ui, p: &Palette, on: &mut bool, label: &str, enabled: bool) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    // 滑轨仍然保持 20 点高。上下各给 4 点余量，不把相邻的说明文字算进点击区。
    let track_size = Vec2::from(size::TOGGLE);
    let (hit, mut response) = ui.allocate_exact_size(Vec2::new(track_size.x, space::S28), sense);
    let rect = egui::Rect::from_center_size(hit.center(), track_size);
    if enabled {
        response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    if enabled && response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let state = *on;
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, state, label));
    let t = transition(ui, response.id, *on);
    // 开：主色的槽；关：灰色的槽。不能点时整体变淡。
    let mut track = lerp(p.line_strong, p.accent.solid, t);
    let mut knob = p.on_accent;
    if !enabled {
        track = lerp(p.surface, track, 0.5);
        knob = lerp(track, knob, 0.5);
    }
    let radius = rect.height() / 2.0;
    if enabled && response.hovered() {
        track = lerp(
            track,
            p.ink,
            if response.is_pointer_button_down_on() {
                0.20
            } else {
                0.10
            },
        );
    }
    ui.painter().rect_filled(rect, radius, track);
    let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
    ui.painter().circle_filled(
        egui::pos2(x, rect.center().y),
        radius - size::TOGGLE_INSET,
        knob,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(size::LINE_STRONG),
            radius + size::LINE_STRONG,
            Stroke::new(size::LINE_STRONG, p.ring),
            StrokeKind::Outside,
        );
    }
    response
}

pub(super) fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| {
        let v = f32::from(x) + (f32::from(y) - f32::from(x)) * t.clamp(0.0, 1.0);
        // 夹在 0..=255 之内
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let v = v.round() as u8;
        v
    };
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// 状态圆点。没有连接（离线、关闭）时画空心的：不只靠颜色区分。
pub fn paint_dot(painter: &Painter, center: Pos2, p: &Palette, signal: Signal) {
    let color = p.signal(signal).solid;
    let r = size::DOT / 2.0;
    match signal {
        Signal::Direct | Signal::Relay | Signal::Problem => {
            painter.circle_filled(center, r, color);
        }
        Signal::Idle => {
            painter.circle_stroke(
                center,
                r - size::DOT_RING / 2.0,
                Stroke::new(size::DOT_RING, color),
            );
        }
    }
}

/// 状态标签（胶囊）：圆点加文字，浅色底。整个标签自己画，宽度贴合内容，
/// 在右对齐的布局里也不会反过来或被拉宽。
pub fn pill(ui: &mut Ui, p: &Palette, label: &str, signal: Signal) -> Response {
    pill_within(ui, p, label, signal, f32::INFINITY)
}

/// 状态标签，文字最宽 `max_text` 点，放不下时截断成省略号（全文由调用方放进悬停提示）。
pub fn pill_within(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    signal: Signal,
    max_text: f32,
) -> Response {
    status_pill(ui, p, label, signal, max_text, false)
}

/// 可展开的状态只有一个点击和焦点区域，覆盖状态点、文字和箭头。
pub(super) fn status_pill(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    signal: Signal,
    max_text: f32,
    expandable: bool,
) -> Response {
    let colors = p.signal(signal);
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_owned(),
        font_id(font::BODY, Weight::Medium),
        colors.text,
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_text,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    let (pad, gap, arrow) = if expandable {
        (space::S8, space::S6, space::S6 + font::CAPTION)
    } else {
        (space::S12, space::S8, 0.)
    };
    let width = pad * 2. + size::DOT + gap + galley.size().x + arrow;
    let height = if expandable {
        size::CONTROL_SMALL
    } else {
        galley.size().y + 2. * space::S4
    };
    let sense = if expandable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CONTROL, colors.soft);
    let response = if expandable {
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
        response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, open, label));
        if open || response.hovered() || response.has_focus() {
            let line = if response.has_focus() {
                size::LINE_STRONG
            } else {
                size::LINE
            };
            painter.rect_stroke(
                rect,
                radius::CONTROL,
                Stroke::new(line, p.ring),
                StrokeKind::Inside,
            );
        }
        painter.text(
            rect.right_center() - Vec2::new(pad + font::CAPTION / 2., 0.),
            egui::Align2::CENTER_CENTER,
            if open {
                icon::CARET_UP
            } else {
                icon::CARET_DOWN
            },
            FontId::proportional(font::CAPTION),
            colors.text,
        );
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, label));
        response
    };
    let dot = egui::pos2(rect.left() + pad + size::DOT / 2., rect.center().y);
    paint_dot(painter, dot, p, signal);
    let at = egui::pos2(
        dot.x + size::DOT / 2.0 + gap,
        rect.center().y - galley.size().y / 2.0,
    );
    painter.galley(at, galley, colors.text);
    response
}

/// 控件的三档大小。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlSize {
    /// 连接表单、设备码旁边。
    Large,
    /// 表格行、工具栏。
    Medium,
    /// 行内。
    Small,
}

impl ControlSize {
    /// 高度。
    #[must_use]
    pub const fn height(self) -> f32 {
        match self {
            Self::Large => size::CONTROL_LARGE,
            Self::Medium => size::CONTROL,
            Self::Small => size::CONTROL_SMALL,
        }
    }

    /// 文字按钮左右的内边距。
    #[must_use]
    pub const fn padding(self) -> f32 {
        match self {
            Self::Large => space::S20,
            Self::Medium => space::S14,
            Self::Small => space::S12,
        }
    }

    /// 字号。
    #[must_use]
    pub const fn font(self) -> f32 {
        match self {
            Self::Large | Self::Medium => font::BODY,
            Self::Small => font::SMALL,
        }
    }
}

/// 对话框按当前可用逻辑尺寸分档。只收紧排版，保留可点击的最小高度和焦点环。
#[derive(Clone, Copy)]
pub(super) struct DialogMetrics {
    pub title: f32,
    pub body: f32,
    pub gap: f32,
    pub padding: u8,
    pub radius: u8,
    pub button_width: f32,
    pub button_height: f32,
    control: ControlSize,
}

impl DialogMetrics {
    pub(super) fn for_size(screen: Vec2) -> Self {
        let compact = screen.x <= 440. || screen.y <= 320.;
        let control = if compact {
            ControlSize::Small
        } else {
            ControlSize::Medium
        };
        Self {
            title: if compact { 15. } else { font::HEADING },
            body: control.font(),
            gap: if compact { space::S8 } else { space::S12 },
            padding: if compact { 16 } else { 20 },
            radius: if compact { 10 } else { 14 },
            button_width: if compact { 68. } else { 80. },
            button_height: control.height(),
            control,
        }
    }

    pub(super) fn control_size(self) -> ControlSize {
        self.control
    }

    /// 内容宽度不含内边距和描边。窗口缩窄后保留两侧可点击的遮罩。
    pub(super) fn content_width(self, screen: Vec2, max_inner: f32) -> f32 {
        let edge = if self.control == ControlSize::Small {
            space::S20
        } else {
            space::S24
        };
        let inset = edge + f32::from(self.padding) + size::LINE;
        (screen.x - 2. * inset).max(0.).min(max_inner)
    }

    /// 取消固定在主操作左边，长标签按字宽扩展，键盘操作和鼠标走同一条路径。
    pub(super) fn actions(self, ui: &mut Ui, p: &Palette, action: &str, cancel: &str) -> bool {
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), self.button_height),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = self.gap;
                let go = primary_button_width(ui, p, action, self.control, true, self.button_width);
                if secondary_button_width(ui, p, cancel, self.control, true, self.button_width)
                    .clicked()
                {
                    ui.close();
                }
                go.clicked()
            },
        )
        .inner
    }

    pub(super) fn frame(self, ctx: &egui::Context, p: &Palette) -> Frame {
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(size::LINE, p.line))
            .corner_radius(self.radius)
            .shadow(ctx.style().visuals.popup_shadow)
            .inner_margin(f32::from(self.padding))
    }
}

/// 按指定的大小放一个按钮。不能点时保持不透明（egui 默认把整个控件变淡，白字会看不清），
/// 由调用方给出不能点时的颜色。
fn add_button(
    ui: &mut Ui,
    button: egui::Button<'_>,
    min: Vec2,
    padding: f32,
    enabled: bool,
) -> Response {
    let old_padding = ui.spacing().button_padding;
    let old_alpha = ui.visuals().disabled_alpha;
    ui.spacing_mut().button_padding = Vec2::new(padding, 0.0);
    ui.visuals_mut().disabled_alpha = 1.0;
    let response = ui.add_enabled(enabled, button.min_size(min));
    ui.spacing_mut().button_padding = old_padding;
    ui.visuals_mut().disabled_alpha = old_alpha;
    if response.has_focus() && response.enabled() {
        let p = Palette::of(ui.ctx());
        // 弹框中的动作紧靠排列，焦点环向内画，避免取消看起来比旁边的主按钮大一圈。
        let in_dialog = ui.memory(|m| m.top_modal_layer() == Some(ui.layer_id()));
        let (rect, kind) = if in_dialog {
            (response.rect, StrokeKind::Inside)
        } else {
            (response.rect.expand(1.), StrokeKind::Outside)
        };
        ui.painter().rect_stroke(
            rect,
            radius::CONTROL,
            Stroke::new(size::LINE_STRONG, p.ring),
            kind,
        );
    }
    response
}

/// 鼠标停在实心按钮上时盖一层半透明的字色，让按钮看得出“能点”。
fn hover_wash(ui: &Ui, response: &Response, on: Color32) {
    let active = response.enabled() && response.hovered();
    let t = transition(ui, response.id.with("hover"), active);
    let wash = if response.is_pointer_button_down_on() {
        Color32::from_black_alpha(34)
    } else {
        on.gamma_multiply(t * 0.075)
    };
    ui.painter()
        .rect_filled(response.rect, radius::CONTROL, wash);
    // 实心操作的背景可能和蓝色焦点环相近，再用按钮前景色标出内沿。
    if response.has_focus() && ui.memory(|m| m.top_modal_layer() == Some(ui.layer_id())) {
        ui.painter().rect_stroke(
            response.rect.shrink(size::LINE_STRONG),
            radius::CONTROL - size::LINE_STRONG,
            Stroke::new(size::LINE, on),
            StrokeKind::Inside,
        );
    }
}

/// 主按钮：主色底、反色字。一个区域里只放一个。
pub fn primary_button(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    size: ControlSize,
    enabled: bool,
) -> Response {
    primary_button_width(ui, p, label, size, enabled, 0.)
}

/// 内嵌连接按钮在宽屏上高 48 点，窄屏留出 44 点点击区。
pub(super) fn connect_action(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    width: f32,
    tall: bool,
) -> Response {
    let button = egui::Button::new(text(label, 15., Weight::Medium).color(p.on_accent))
        .fill(p.accent.solid)
        .stroke(Stroke::NONE)
        .corner_radius(radius::CONTROL);
    let response = add_button(
        ui,
        button,
        Vec2::new(width, if tall { 48. } else { 44. }),
        space::S8,
        true,
    );
    hover_wash(ui, &response, p.on_accent);
    response
}

/// 指定主操作在表单中独占的宽度。
pub fn primary_button_width(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    size: ControlSize,
    enabled: bool,
    width: f32,
) -> Response {
    let (fill, color) = if enabled {
        (p.accent.solid, p.on_accent)
    } else {
        (p.track, p.disabled)
    };
    let button = egui::Button::new(text(label, size.font(), Weight::Semibold).color(color))
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(radius::CONTROL);
    let response = add_button(
        ui,
        button,
        Vec2::new(width, size.height()),
        size.padding(),
        enabled,
    );
    hover_wash(ui, &response, p.on_accent);
    response
}

/// 使用原生复选框，保留键盘、标签热区和读屏支持。仅在控件内部设置颜色。
pub fn checkbox(
    ui: &mut Ui,
    p: &Palette,
    value: &mut bool,
    label: &str,
    enabled: bool,
) -> Response {
    ui.scope(|ui| {
        ui.spacing_mut().icon_width = space::S16;
        ui.spacing_mut().icon_width_inner = space::S10;
        ui.spacing_mut().icon_spacing = space::S8;
        let w = &mut ui.visuals_mut().widgets;
        for (style, hot) in [
            (&mut w.inactive, false),
            (&mut w.hovered, true),
            (&mut w.active, true),
        ] {
            style.corner_radius = CornerRadius::same(4);
            style.fg_stroke = Stroke::new(size::LINE_STRONG, p.on_accent);
            style.bg_fill = match (*value, hot) {
                (true, true) => lerp(p.accent.solid, p.ink, 0.12),
                (true, false) => p.accent.solid,
                (false, true) => p.accent.soft,
                (false, false) => p.surface,
            };
            style.bg_stroke = if *value {
                Stroke::NONE
            } else {
                Stroke::new(size::LINE, if hot { p.ring } else { p.muted })
            };
        }
        let caption = text(label, font::SMALL, Weight::Regular).color(p.ink);
        let response = ui.add_enabled(enabled, egui::Checkbox::new(value, caption));
        if response.has_focus() {
            ui.painter().rect_stroke(
                response.rect.expand(space::S2),
                radius::CONTROL,
                Stroke::new(size::LINE_STRONG, p.ring),
                StrokeKind::Outside,
            );
        }
        if response.changed() {
            ui.ctx().request_repaint();
        }
        response
    })
    .inner
}

/// 单选项：圆圈的边框用 `muted` 色，在面色底上对比度不低于 3:1（WCAG 非文字对比度），
/// 没选中的圈在浅色、深色两套里都看得清。
pub fn radio<T: PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    current: &mut T,
    value: T,
    label: &str,
) -> Response {
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.bg_stroke = Stroke::new(size::LINE * 1.5, p.muted);
        w.inactive.bg_fill = p.surface;
        w.hovered.bg_stroke = Stroke::new(size::LINE * 1.5, p.ink);
        w.hovered.bg_fill = p.surface;
        ui.radio_value(current, value, label)
    })
    .inner
}

/// 列表行里的主操作在悬停时填充主色，静止时只保留描边。
/// 字重、内边距和高度和 `primary_button` 完全一样，悬停时界面不会跳动。
pub fn row_primary_button(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    size: ControlSize,
    hot: bool,
    width: f32,
) -> Response {
    if hot {
        return primary_button_width(ui, p, label, size, true, width);
    }
    let button = egui::Button::new(text(label, size.font(), Weight::Semibold).color(p.accent.text))
        .fill(p.surface)
        .stroke(Stroke::new(size::LINE, p.line_strong))
        .corner_radius(radius::CONTROL);
    add_button(
        ui,
        button,
        Vec2::new(width, size.height()),
        size.padding(),
        true,
    )
}

/// 保持原生按钮的语义和焦点，只为底色做插值。按下和键盘焦点立即响应。
fn subtle_button(
    ui: &mut Ui,
    p: &Palette,
    button: egui::Button<'_>,
    min: Vec2,
    padding: f32,
    enabled: bool,
    quiet: bool,
) -> Response {
    let layer = ui.painter().add(egui::Shape::Noop);
    let button = button
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .corner_radius(radius::CONTROL);
    let response = add_button(ui, button, min, padding, enabled);
    let active = response.enabled() && (response.hovered() || response.has_focus());
    let t = transition(ui, response.id.with("button-hover"), active);
    let fill = if response.enabled() && response.is_pointer_button_down_on() {
        p.track
    } else if quiet {
        p.hover.gamma_multiply(t)
    } else {
        lerp(p.row_hover, p.hover, t)
    };
    ui.painter().set(
        layer,
        egui::Shape::rect_filled(response.rect, radius::CONTROL, fill),
    );
    response
}

/// 次要按钮：浅色底、墨色字。
pub fn secondary_button(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    size: ControlSize,
    enabled: bool,
) -> Response {
    secondary_button_width(ui, p, label, size, enabled, 0.)
}

/// 表格里的次要操作与同一列的主操作对齐。
pub(super) fn secondary_button_width(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    size: ControlSize,
    enabled: bool,
    width: f32,
) -> Response {
    let color = if enabled { p.ink } else { p.disabled };
    let button = egui::Button::new(text(label, size.font(), Weight::Regular).color(color));
    subtle_button(
        ui,
        p,
        button,
        Vec2::new(width, size.height()),
        size.padding(),
        enabled,
        false,
    )
}

/// 已经打开了的功能的按钮（设备行上的“远程控制”“终端”“文件”，对应的窗口开着）：
/// 绿色浅底、绿边、绿字，前面一个对勾。绿色在这套界面里就是“已连上”，和状态点同一个意思；
/// 大小、字号、内边距和 `secondary_button` 一样，点它是把那个窗口切到前台，不是再开一个。
pub fn open_button(ui: &mut Ui, p: &Palette, label: &str, size: ControlSize) -> Response {
    let label = format!("{}  {label}", icon::CHECK);
    let button = egui::Button::new(text(&label, size.font(), Weight::Medium).color(p.direct.text))
        .fill(p.direct.soft)
        .stroke(Stroke::new(size::LINE, p.direct.solid))
        .corner_radius(radius::CONTROL);
    add_button(
        ui,
        button,
        Vec2::new(0.0, size.height()),
        size.padding(),
        true,
    )
}

/// 只有图标的“已打开”按钮（窄的行里）：样子和 [`open_button`] 一样，右上角多一个绿点，
/// 没有文字时靠它和图标颜色看出已打开；`tip` 是说明，也是读屏软件念的名字。
pub fn open_icon_button(
    ui: &mut Ui,
    p: &Palette,
    glyph: &str,
    tip: &str,
    size: ControlSize,
) -> Response {
    let button = egui::Button::new(text(glyph, font::ICON, Weight::Regular).color(p.direct.text))
        .fill(p.direct.soft)
        .stroke(Stroke::new(size::LINE, p.direct.solid))
        .corner_radius(radius::CONTROL);
    let response = add_button(ui, button, Vec2::splat(size.height()), 0.0, true);
    let dot_at = response.rect.right_top() + Vec2::new(-space::S4, space::S4);
    ui.painter()
        .circle_filled(dot_at, size::DOT / 2.0, p.direct.solid);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tip));
    response.on_hover_text(tip)
}

/// 危险操作按钮（结束会话、断开）：红底白字。
pub fn danger_button(ui: &mut Ui, p: &Palette, label: &str, size: ControlSize) -> Response {
    danger_button_width(ui, p, label, size, 0.)
}

pub(super) fn danger_button_width(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    size: ControlSize,
    width: f32,
) -> Response {
    let button = egui::Button::new(text(label, size.font(), Weight::Semibold).color(ON_DANGER))
        .fill(p.danger_fill)
        .stroke(Stroke::NONE)
        .corner_radius(radius::CONTROL);
    let response = add_button(
        ui,
        button,
        Vec2::new(width, size.height()),
        size.padding(),
        true,
    );
    hover_wash(ui, &response, ON_DANGER);
    response
}

/// 文字按钮（取消、重试、去设置）：没有底和边框，链接色。
pub fn link_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    let button =
        egui::Button::new(text(label, font::BODY, Weight::Medium).color(p.link())).frame(false);
    add_button(
        ui,
        button,
        Vec2::new(0.0, size::CONTROL_SMALL),
        space::S10,
        true,
    )
}

/// 紧邻数值或设备名称的操作。光标进入时才显示按钮背景。
pub fn quiet_icon(ui: &mut Ui, p: &Palette, glyph: &str, hint: &str) -> Response {
    let b = egui::Button::new(text(glyph, font::ICON, Weight::Regular).color(p.muted));
    let r = subtle_button(ui, p, b, Vec2::splat(size::CONTROL_SMALL), 0., true, true);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, r.enabled(), hint));
    r.on_hover_text(hint)
}

/// 只有图标的次要按钮。`tip` 是鼠标停留时的说明，也是读屏软件念的名字。
pub fn icon_button(
    ui: &mut Ui,
    p: &Palette,
    glyph: &str,
    tip: &str,
    size: ControlSize,
) -> Response {
    let button = egui::Button::new(text(glyph, font::ICON, Weight::Regular).color(p.ink))
        .corner_radius(radius::CONTROL);
    let response = subtle_button(ui, p, button, Vec2::splat(size.height()), 0., true, false);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, response.enabled(), tip));
    response.on_hover_text(tip)
}

/// 标题栏页签。相同的点击范围，选中时增加底部指示线。
pub fn nav_item(ui: &mut Ui, p: &Palette, glyph: &str, label: &str, selected: bool) -> Response {
    let color = if selected { p.accent.text } else { p.muted };
    let weight = Weight::Medium;
    let mut job = egui::text::LayoutJob::default();
    let part = |size: f32, weight: Weight| egui::TextFormat {
        font_id: font_id(size, weight),
        color,
        valign: Align::Center,
        ..Default::default()
    };
    job.append(glyph, 0.0, part(font::ICON, Weight::Regular));
    job.append(
        label,
        if glyph.is_empty() { 0. } else { space::S10 },
        part(font::BODY, weight),
    );
    let layer = ui.painter().add(egui::Shape::Noop);
    // 无边框按钮不使用内部留白，显式保留文字两侧的点击区。
    let title = ui.fonts(|fonts| fonts.layout_job(job));
    let w = (title.size().x + space::S24).max(space::S44 + space::S36);
    let button = egui::Button::new(title).frame(false);
    let response = add_button(ui, button, Vec2::new(w, size::NAV_ITEM), 0., true);
    let hover = transition(ui, response.id.with("nav-over"), response.hovered());
    ui.painter().set(
        layer,
        egui::Shape::rect_filled(
            response.rect,
            radius::CONTROL,
            if selected {
                p.accent.soft
            } else if response.is_pointer_button_down_on() {
                p.track
            } else {
                p.hover.gamma_multiply(hover)
            },
        ),
    );
    let active = transition(ui, response.id.with("nav-selected"), selected);
    if active > 0.0 {
        let line = egui::Rect::from_center_size(
            response.rect.center_bottom() - Vec2::new(0., 1.),
            Vec2::new(
                (response.rect.width() - space::S24) * active,
                size::LINE_STRONG,
            ),
        );
        ui.painter().rect_filled(line, radius::PILL, p.accent.text);
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, selected, label));
    response
}

/// 大号输入框（连接表单、设置里的地址）。
pub fn big_input(
    ui: &mut Ui,
    p: &Palette,
    value: &mut String,
    hint: &str,
    secret: bool,
) -> Response {
    field(ui, p, value, hint, secret, ControlSize::Large)
}

pub(super) fn field(
    ui: &mut Ui,
    p: &Palette,
    value: &mut String,
    hint: &str,
    secret: bool,
    size: ControlSize,
) -> Response {
    let (margin, hint_size, input_size) = if size == ControlSize::Large {
        (pad(space::S14, space::S10), font::BODY, font::SUBTITLE)
    } else {
        (pad(space::S10, space::S6), font::SMALL, font::BODY)
    };
    add_field(
        ui,
        p,
        egui::TextEdit::singleline(value)
            .hint_text(RichText::new(hint).size(hint_size).color(p.muted))
            .password(secret)
            .font(font_id(input_size, Weight::Regular))
            .margin(margin)
            .vertical_align(Align::Center)
            .min_size(Vec2::new(0.0, size.height()))
            .desired_width(f32::INFINITY),
    )
}

/// 输入和搜索共用边界与悬停反馈，焦点颜色交给 TextEdit 处理。
fn add_field(ui: &mut Ui, p: &Palette, field: egui::TextEdit<'_>) -> Response {
    let old = ui.visuals().widgets.clone();
    ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(size::LINE, p.line_strong);
    ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(size::LINE, p.ring);
    let response = ui.add(field);
    ui.visuals_mut().widgets = old;
    response
}

/// 校验结果与字段标签共用一行，报错时后面的控件保持原位。
pub(super) fn field_label(ui: &mut Ui, p: &Palette, label: &str, error: Option<&str>) {
    if let Some(error) = error {
        let message = text(
            format!("{}  {error}", icon::WARNING),
            font::SMALL,
            Weight::Regular,
        );
        ui.add(egui::Label::new(message.color(p.problem.text)).truncate())
            .on_hover_text(error);
    } else {
        let _ = muted(ui, p, label);
    }
}

/// 设备码输入框尾部的操作与文本热区分开，内容存在时可以一次清空。
pub(super) fn target_input(
    ui: &mut Ui,
    p: &Palette,
    value: &mut String,
    hint: &str,
    action: &str,
) -> (Response, bool) {
    let width = ui.available_width();
    let mut margin = pad(11., 10.);
    margin.right = 48;
    if width > 330. {
        margin.left = 43;
    }
    let edit = ui.add(
        egui::TextEdit::singleline(value)
            .frame(false)
            .hint_text(
                RichText::new(hint)
                    .size(if width > 390. { 17. } else { 15. })
                    .color(p.muted),
            )
            .font(font_id(17., Weight::Regular))
            .margin(margin)
            .vertical_align(Align::Center)
            .min_size(Vec2::new(0., 44.))
            .desired_width(f32::INFINITY),
    );
    if width > 330. {
        ui.painter().text(
            edit.rect.left_center() + Vec2::new(21., 0.),
            egui::Align2::CENTER_CENTER,
            icon::MAGNIFYING_GLASS,
            font_id(21., Weight::Regular),
            p.muted,
        );
    }
    let rect = egui::Rect::from_center_size(
        edit.rect.right_center() - Vec2::new(24., 0.),
        Vec2::splat(44.),
    );
    let action_button = ui
        .place(
            rect,
            egui::Button::new("")
                .min_size(rect.size())
                .frame_when_inactive(false),
        )
        .on_hover_text(action);
    action_button
        .widget_info(|| WidgetInfo::labeled(WidgetType::Button, action_button.enabled(), action));
    let center = action_button.rect.center();
    let color = if action_button.hovered() {
        p.link()
    } else {
        p.ink
    };
    if value.is_empty() {
        let stroke = Stroke::new(1.5_f32, color);
        ui.painter().rect_stroke(
            egui::Rect::from_center_size(center, Vec2::new(13., 16.)),
            2,
            stroke,
            StrokeKind::Middle,
        );
        ui.painter().rect(
            egui::Rect::from_center_size(center - Vec2::new(0., 8.), Vec2::new(7., 4.)),
            1,
            p.surface,
            stroke,
            StrokeKind::Middle,
        );
    } else {
        ui.painter().text(
            center,
            egui::Align2::CENTER_CENTER,
            icon::X,
            font_id(font::ICON, Weight::Regular),
            color,
        );
    }
    let click = action_button.clicked();
    (edit, click)
}

/// 通过查找快捷键进入输入框时，下一次输入替换原文。普通点击仍由系统定位光标。
pub(super) fn select_all(edit: &Response, value: &str) {
    let mut state = egui::TextEdit::load_state(&edit.ctx, edit.id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(value.chars().count()),
        )));
    state.store(&edit.ctx, edit.id);
    edit.request_focus();
}

/// 搜索框保持图标、输入起点与外框位置不变；尾部按钮只清空关键词。
pub fn search_input(
    ui: &mut Ui,
    p: &Palette,
    value: &mut String,
    s: &super::i18n::Strings,
    width: f32,
) -> Response {
    let margin = MarginF32 {
        left: size::CONTROL_SMALL,
        right: if value.is_empty() {
            space::S10
        } else {
            size::CONTROL
        },
        top: space::S6,
        bottom: space::S6,
    };
    let inner = width + 2. * space::S10 - margin.left - margin.right;
    let mut edit = add_field(
        ui,
        p,
        egui::TextEdit::singleline(value)
            .hint_text(RichText::new(s.recent_search_hint).color(p.muted))
            .margin(margin)
            .vertical_align(Align::Center)
            .min_size(Vec2::new(0., size::CONTROL))
            .desired_width(inner),
    );
    edit.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, s.recent_search_label));
    ui.painter().text(
        edit.rect.left_center() + Vec2::new(space::S16, 0.),
        egui::Align2::CENTER_CENTER,
        icon::MAGNIFYING_GLASS,
        font_id(font::BODY, Weight::Regular),
        if edit.has_focus() { p.link() } else { p.muted },
    );
    if !value.is_empty() {
        let center = edit.rect.right_center() - Vec2::new(size::CONTROL / 2., 0.);
        let area = egui::Rect::from_center_size(center, Vec2::splat(size::CONTROL_SMALL));
        let mut action = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(area)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        if quiet_icon(&mut action, p, icon::X, s.clear_search).clicked() {
            value.clear();
            edit.mark_changed();
            edit.request_focus();
        }
    }
    edit
}

/// 品牌标志（小写的 p 和 d，中间一个青绿的点表示直连）。几何照 `packaging/icons/peerdesk-mark.svg`
/// 的 20 格画法：改标志时两边一起改。`side` 是边长。
pub fn brand_mark(ui: &mut Ui, p: &Palette, side: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, "PeerDesk"));
    let unit = side / 20.0;
    let at = |x: f32, y: f32| rect.min + Vec2::new(x, y) * unit;
    let painter = ui.painter();
    // 两个碗：笔画宽 2.4 格，沿笔画中线描（外框 7.4 格见方、圆角 3.4，中线往里收半个笔画）
    let bowl = Stroke::new(2.4 * unit, p.ink);
    for (x, y) in [(2.4, 7.0), (12.6, 8.0)] {
        painter.rect_stroke(
            egui::Rect::from_min_size(at(x, y), Vec2::splat(5.0 * unit)),
            2.2 * unit,
            bowl,
            StrokeKind::Middle,
        );
    }
    // 两条竖：p 的往下，d 的往上
    for (x, y) in [(1.2, 9.2), (16.4, 1.2)] {
        painter.rect_filled(
            egui::Rect::from_min_size(at(x, y), Vec2::new(2.4, 9.6) * unit),
            1.2 * unit,
            p.ink,
        );
    }
    // 中间的青色点是品牌标志，不是界面主色（不随主色变）
    let teal = if p.dark {
        Color32::from_rgb(0x3C, 0xC5, 0xB8)
    } else {
        Color32::from_rgb(0x0B, 0x7A, 0x75)
    };
    painter.circle_filled(at(10.0, 10.0), 1.2 * unit, teal);
    response
}

/// 状态圆点（占一个圆点的位置，和旁边的文字竖直居中）。
pub fn dot(ui: &mut Ui, p: &Palette, signal: Signal) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size::DOT), Sense::hover());
    paint_dot(ui.painter(), rect.center(), p, signal);
    response
}

/// 带字距的文字（设备码、密码）：`tracking` 是字距占字号的比例。
#[must_use]
pub fn spaced(
    content: &str,
    size: f32,
    weight: Weight,
    tracking: f32,
    color: Color32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        content,
        0.0,
        egui::TextFormat {
            font_id: font_id(size, weight),
            extra_letter_spacing: size * tracking,
            color,
            ..Default::default()
        },
    );
    job
}

/// 分段选择：一排互斥的选项放在一个槽里，选中的那段是面色。选了别的返回 `true`。
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    Frame::new()
        .fill(if p.dark {
            p.track
        } else {
            lerp(p.surface, p.track, 0.62)
        })
        .corner_radius(radius::TRACK)
        .inner_margin(pad(size::TRACK_INSET, size::TRACK_INSET))
        .show(ui, |ui| {
            // 放在右对齐的布局里时倒着放，看到的顺序才和给的一样
            let reversed = ui.layout().prefer_right_to_left();
            let mut ordered: Vec<&(T, &str)> = options.iter().collect();
            if reversed {
                ordered.reverse();
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S2;
                for (value, label) in ordered {
                    let selected = *current == *value;
                    let (fill, color, weight) = if selected {
                        (p.surface, p.accent.text, Weight::Semibold)
                    } else {
                        (Color32::TRANSPARENT, p.muted, Weight::Medium)
                    };
                    let button = egui::Button::new(text(*label, font::BODY, weight).color(color))
                        .fill(fill)
                        .stroke(if selected {
                            Stroke::new(size::LINE, p.line)
                        } else {
                            Stroke::NONE
                        })
                        .corner_radius(radius::CONTROL);
                    let response =
                        add_button(ui, button, Vec2::new(0.0, size::SEGMENT), space::S10, true);
                    response.widget_info(|| {
                        WidgetInfo::selected(WidgetType::RadioButton, true, selected, *label)
                    });
                    if response.has_focus() {
                        ui.painter().rect_stroke(
                            response.rect,
                            radius::CONTROL,
                            Stroke::new(size::LINE_STRONG, p.ring),
                            StrokeKind::Inside,
                        );
                    } else if !selected && response.hovered() {
                        ui.painter().rect_filled(
                            response.rect,
                            radius::CONTROL,
                            p.ink.gamma_multiply(0.045),
                        );
                    }
                    if response.clicked() && !selected {
                        *current = *value;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// 在短列表里持续显示滚动手柄，避免误以为只提供首屏的几项操作。
pub(super) fn menu_scroll() -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        foreground_color: true,
        bar_width: space::S4,
        bar_inner_margin: space::S6,
        ..egui::style::ScrollStyle::solid()
    }
}

/// 根据字体和可用宽度从中间省略，保留文件扩展名、组合键或标签的首尾。
pub(super) fn middle_ellipsis(ui: &Ui, name: &str, width: f32, font: FontId) -> String {
    let layout = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), ui.visuals().text_color())
    };
    let full = layout(name);
    if full.size().x <= width {
        return name.to_owned();
    }
    let Some(row) = full.rows.first() else {
        return String::new();
    };
    let available = (width - layout("…").size().x - 2.).max(0.);
    let tail_x = full.size().x - (available * 0.5).min(104.);
    let suffix = row
        .glyphs
        .iter()
        .position(|g| g.pos.x >= tail_x)
        .unwrap_or(row.glyphs.len());
    let tail_width = row
        .glyphs
        .get(suffix)
        .map_or(0., |g| full.size().x - g.pos.x);
    let mut result: String = row
        .glyphs
        .iter()
        .take(suffix)
        .take_while(|g| g.pos.x + g.advance_width <= available - tail_width)
        .map(|g| g.chr)
        .collect();
    result.push('…');
    result.extend(row.glyphs.iter().skip(suffix).map(|g| g.chr));
    result
}

/// 空状态、出错状态：面板里居中的一个图标和一句话（说清楚为什么空、下一步做什么）。
pub fn empty_state(ui: &mut Ui, p: &Palette, glyph: &str, message: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(space::S24);
        ui.label(text(glyph, font::ICON_HERO, Weight::Regular).color(p.idle.solid));
        ui.add_space(space::S6);
        ui.add(egui::Label::new(text(message, font::SMALL, Weight::Regular).color(p.muted)).wrap());
        ui.add_space(space::S24);
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;

    /// 在无界面的 egui 里跑一帧。
    fn frame(dark: bool, f: impl FnMut(&mut Ui)) {
        let ctx = egui::Context::default();
        let _ = install(&ctx);
        ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
        let mut f = f;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| f(ui));
        });
    }

    /// 在一个持续的 egui 上下文里跑几帧：第一帧排版，之后每帧可以送事件。
    fn frames<R>(events: Vec<Vec<egui::Event>>, mut f: impl FnMut(&mut Ui) -> R) -> Vec<R> {
        let ctx = egui::Context::default();
        let _ = install(&ctx);
        ctx.set_theme(Theme::Light);
        let mut out = Vec::new();
        for evs in events {
            let raw = egui::RawInput {
                events: evs,
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| out.push(f(ui)));
            });
        }
        out
    }

    fn click_at(pos: Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    #[test]
    fn interrupted_hover_reverses_without_jumping_and_settles() {
        let ctx = egui::Context::default();
        set_reduced(&ctx, false);
        let mut samples = Vec::new();
        for frame in 0..18 {
            let raw = egui::RawInput {
                time: Some(f64::from(frame) / 60.),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    samples.push(transition(
                        ui,
                        egui::Id::new("hover"),
                        (2..=5).contains(&frame),
                    ));
                });
            });
        }
        assert!(samples[5] > 0.3 && samples[5] < 0.7);
        assert!(samples[6] < samples[5]);
        assert!(samples.windows(2).all(|v| (v[1] - v[0]).abs() < 0.22));
        assert_eq!(samples.last(), Some(&0.));
    }

    #[test]
    fn reduced_motion_survives_appearance_changes_and_restart() {
        let dir = std::env::temp_dir().join(format!("peerdesk-motion-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let _ = install(&ctx);
        let draw = |ui: &mut Ui| {
            reduce_motion_option(ui, &Palette::LIGHT, &crate::gui::i18n::EN, &dir);
        };
        for events in [vec![], click_at(egui::pos2(15., 24.))] {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, draw);
                },
            );
        }
        assert_eq!(ctx.style().animation_time, 0.);
        let next = egui::Context::default();
        restore_motion(&next, &dir);
        for theme in [Theme::Light, Theme::Dark] {
            next.set_theme(theme);
            for target in [true, false, true] {
                let _ = next.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert_eq!(
                            transition(ui, egui::Id::new("tab"), target),
                            if target { 1. } else { 0. }
                        );
                    });
                });
            }
        }
        let _ = std::fs::remove_file(dir.join(MOTION_FILE));
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn finding_again_replaces_the_whole_multilingual_query() {
        let mut query = String::from("设计 Studio");
        let mut first = true;
        let _ = frames(vec![vec![], vec![egui::Event::Text("782".into())]], |ui| {
            let p = Palette::of(ui.ctx());
            let edit = search_input(ui, &p, &mut query, &crate::gui::i18n::ZH, 220.);
            if std::mem::take(&mut first) {
                select_all(&edit, &query);
            }
        });
        assert_eq!(query, "782");
    }

    #[test]
    fn clearing_a_search_keeps_its_width_and_accepts_typing_immediately() {
        for rtl in [false, true] {
            let mut query = String::from("Studio");
            let mut draw = |ui: &mut Ui| {
                let p = Palette::of(ui.ctx());
                let layout = if rtl {
                    Layout::right_to_left(Align::Center)
                } else {
                    Layout::left_to_right(Align::Center)
                };
                ui.set_width(330.);
                ui.horizontal(|ui| {
                    ui.with_layout(layout, |ui| {
                        let edit = search_input(ui, &p, &mut query, &crate::gui::i18n::EN, 220.);
                        (edit.rect, edit.changed(), edit.has_focus(), query.clone())
                    })
                    .inner
                })
                .inner
            };
            let rect = frames(vec![vec![]], &mut draw)[0].0;
            let target = rect.right_center() - Vec2::new(18., 0.);
            let steps = frames(
                vec![
                    vec![],
                    click_at(target),
                    vec![egui::Event::Text("a".into())],
                ],
                draw,
            );
            assert_eq!(steps[1].3, "");
            assert!(steps[1].1 && steps[1].2);
            assert_eq!(steps[2].3, "a");
            assert!(steps.iter().all(|step| step.0 == rect));
        }
    }

    #[test]
    fn the_copy_button_is_stable_for_narrow_and_wide_device_digits() {
        for dark in [false, true] {
            frame(dark, |ui| {
                let palette = Palette::of(ui.ctx());
                let mut first = None;
                for code in ["111 111 111", "888 888 888", "123 456 789"] {
                    ui.horizontal(|ui| {
                        ui.set_width(396.);
                        local_code(ui, &palette, code);
                        let copy = quiet_icon(ui, &palette, icon::COPY, "Copy");
                        assert!(copy.rect.right() <= ui.max_rect().right());
                        let x = copy.rect.center().x;
                        assert_eq!(x, *first.get_or_insert(x));
                    });
                }
            });
        }
    }

    #[test]
    fn revealing_or_rotating_the_password_keeps_the_eye_under_the_pointer() {
        for dark in [false, true] {
            frame(dark, |ui| {
                let p = Palette::of(ui.ctx());
                let mut first = None;
                for shown in ["••••••••", "jjjjjjjj", "mmmmmmmm", "8sn2e35z"] {
                    ui.horizontal(|ui| {
                        ui.set_width(396.);
                        ui.spacing_mut().item_spacing.x = space::S8;
                        local_secret(ui, &p, shown);
                        let eye = quiet_icon(ui, &p, icon::EYE, "Show");
                        let _ = quiet_icon(ui, &p, icon::COPY, "Copy");
                        let renew = quiet_icon(ui, &p, icon::ARROWS_CLOCKWISE, "Renew");
                        assert!(renew.rect.right() <= ui.max_rect().right());
                        let position = eye.rect.center().x;
                        assert_eq!(position, *first.get_or_insert(position));
                    });
                }
            });
        }
    }

    #[test]
    fn switches_accept_clicks_near_the_track_but_never_when_disabled() {
        let draw = |ui: &mut Ui, enabled| {
            let p = Palette::of(ui.ctx());
            let mut on = false;
            let response = toggle(ui, &p, &mut on, "Allow access", enabled);
            (response.rect, response.changed(), on)
        };
        let rect = frames(vec![vec![]], |ui| draw(ui, true))[0].0;
        assert!(rect.height() >= space::S28);
        for enabled in [true, false] {
            for y in [-space::S12, space::S12] {
                let click = rect.center() + Vec2::new(0., y);
                let (_, changed, on) =
                    frames(vec![vec![], click_at(click)], |ui| draw(ui, enabled))[1];
                assert_eq!((changed, on), (enabled, enabled));
            }
            let outside = rect.left_center() - Vec2::new(space::S10, 0.);
            let (_, changed, on) =
                frames(vec![vec![], click_at(outside)], |ui| draw(ui, enabled))[1];
            assert!(!changed && !on);
        }
    }

    #[test]
    fn settings_section_is_clickable_to_the_right_of_the_label() {
        let draw = |ui: &mut Ui| {
            ui.set_width(152.);
            let p = Palette::of(ui.ctx());
            let _ = settings_item(ui, &p, icon::DESKTOP, "This PC", true);
            settings_item(ui, &p, icon::WIFI_HIGH, "Network", false)
        };
        let rect = frames(vec![vec![]], draw)[0].rect;
        let click = rect.right_center() - Vec2::new(space::S6, 0.);
        assert!(frames(vec![vec![], click_at(click)], draw)[1].clicked());
    }

    #[test]
    fn long_history_messages_keep_undo_visible_and_clickable() {
        for (message, label) in [
            ("已清空最近连接".to_owned(), "撤销"),
            ("Office".repeat(80), "Undo"),
        ] {
            let draw = |ui: &mut Ui| {
                let p = Palette::of(ui.ctx());
                let start = ui.cursor().left_top();
                let action = undo_bar(ui, &p, &message, label);
                assert!(action.rect.right() - start.x <= 300.);
                assert!(action.rect.bottom() - start.y <= space::S36);
                action
            };
            let at = frames(vec![vec![]], draw)[0].rect.center();
            assert!(frames(vec![vec![], click_at(at)], draw)[1].clicked());
        }
    }

    #[test]
    fn validation_does_not_move_the_field_or_its_actions() {
        let mut error = None;
        let results = frames(vec![vec![], vec![]], |ui| {
            let p = Palette::of(ui.ctx());
            ui.set_width(320.);
            field_label(ui, &p, "Password", error);
            error = Some("A long validation error that would otherwise move the connect button to a new position");
            big_input(ui, &p, &mut String::new(), "Password", true).rect
        });
        assert_eq!(results[0], results[1]);
    }

    #[test]
    fn address_action_is_clickable_without_moving_or_editing_the_input() {
        for action in ["Paste", "清空"] {
            let draw = |ui: &mut Ui| {
                let p = Palette::of(ui.ctx());
                ui.set_width(340.);
                target_input(ui, &p, &mut String::new(), "Device code", action)
            };
            let rect = frames(vec![vec![]], draw)[0].0.rect;
            let click = rect.right_center() - Vec2::new(space::S36, 0.);
            let events = frames(vec![vec![], click_at(click)], draw);
            assert!(events[1].1);
            assert!(!events[1].0.changed());
            assert_eq!(events[1].0.rect, rect);
        }
    }

    #[test]
    fn checkboxes_share_the_label_hit_area_and_respect_disabled_state() {
        for enabled in [true, false] {
            let mut selected = false;
            let mut draw = |ui: &mut Ui| {
                let p = Palette::of(ui.ctx());
                let before = ui.spacing().icon_width;
                let r = checkbox(ui, &p, &mut selected, "Remember password", enabled);
                assert_eq!(ui.spacing().icon_width, before);
                r
            };
            let rect = frames(vec![vec![]], &mut draw)[0].rect;
            let click = rect.right_center() - Vec2::new(space::S6, 0.);
            let responses = frames(vec![vec![], click_at(click), vec![]], draw);
            assert_eq!(selected, enabled);
            assert_eq!(responses[1].changed(), enabled);
            assert!(!responses[2].changed());
        }
    }

    #[test]
    fn a_click_on_a_radio_selects_it_and_the_others_stay() {
        let mut chosen = 0;
        let mut rect = None;
        // 第一帧量出第二个单选项在哪里
        let _ = frames(vec![vec![]], |ui| {
            let p = Palette::of(ui.ctx());
            let _ = radio(ui, &p, &mut chosen, 0, "每次询问");
            rect = Some(radio(ui, &p, &mut chosen, 1, "自动用中继").rect);
        });
        let target = rect.map(|r| r.center()).unwrap();
        let mut chosen = 0;
        let changed = frames(vec![vec![], click_at(target), vec![]], |ui| {
            let p = Palette::of(ui.ctx());
            let first = radio(ui, &p, &mut chosen, 0, "每次询问");
            let second = radio(ui, &p, &mut chosen, 1, "自动用中继");
            first.changed() || second.changed()
        });
        assert_eq!(chosen, 1, "点了第二项，选中值变成它");
        assert!(changed.iter().any(|c| *c), "点的那一帧报告了变化");
        assert!(!changed.last().copied().unwrap_or(true), "之后没有再变");
    }

    #[test]
    fn the_resting_row_button_has_the_same_size_as_the_hot_one() {
        // 悬停时从描边变实心，大小不能变，否则界面会跳
        for size in [ControlSize::Large, ControlSize::Medium, ControlSize::Small] {
            let mut sizes = Vec::new();
            frame(false, |ui| {
                let p = Palette::of(ui.ctx());
                for hot in [false, true] {
                    sizes.push(
                        row_primary_button(ui, &p, "远程控制", size, hot, 0.)
                            .rect
                            .size(),
                    );
                }
            });
            assert_eq!(sizes.len(), 2);
            assert_eq!(sizes[0], sizes[1], "{size:?}：悬停和不悬停一样大");
            assert_eq!(sizes[1], {
                let mut one = Vec2::ZERO;
                frame(false, |ui| {
                    let p = Palette::of(ui.ctx());
                    one = primary_button(ui, &p, "远程控制", size, true).rect.size();
                });
                one
            });
        }
    }

    #[test]
    fn open_buttons_look_open_and_still_report_clicks() {
        for dark in [false, true] {
            frame(dark, |ui| {
                let p = Palette::of(ui.ctx());
                for size in [ControlSize::Large, ControlSize::Medium, ControlSize::Small] {
                    let open = open_button(ui, &p, "终端", size);
                    let normal = secondary_button(ui, &p, "终端", size, true);
                    // 只比高度：前面多了一个对勾，宽度会大一点
                    assert!((open.rect.height() - normal.rect.height()).abs() < 0.5);
                    assert!(open.rect.width() > normal.rect.width());
                    let icon_open = open_icon_button(ui, &p, icon::FOLDER, "已打开", size);
                    let icon_normal = icon_button(ui, &p, icon::FOLDER, "文件", size);
                    assert_eq!(icon_open.rect.size(), icon_normal.rect.size());
                }
            });
        }
        let mut rect = None;
        let _ = frames(vec![vec![]], |ui| {
            let p = Palette::of(ui.ctx());
            rect = Some(open_button(ui, &p, "终端", ControlSize::Small).rect);
        });
        let target = rect.map(|r| r.center()).unwrap();
        let clicks = frames(vec![vec![], click_at(target), vec![]], |ui| {
            let p = Palette::of(ui.ctx());
            open_button(ui, &p, "终端", ControlSize::Small).clicked()
        });
        assert_eq!(clicks.iter().filter(|c| **c).count(), 1);
        let mut rect = None;
        let _ = frames(vec![vec![]], |ui| {
            let p = Palette::of(ui.ctx());
            rect = Some(open_icon_button(ui, &p, icon::FOLDER, "已打开", ControlSize::Small).rect);
        });
        let target = rect.map(|r| r.center()).unwrap();
        let clicks = frames(vec![vec![], click_at(target), vec![]], |ui| {
            let p = Palette::of(ui.ctx());
            open_icon_button(ui, &p, icon::FOLDER, "已打开", ControlSize::Small).clicked()
        });
        assert_eq!(clicks.iter().filter(|c| **c).count(), 1);
    }

    #[test]
    fn clicking_a_row_button_in_either_style_reports_the_click() {
        for hot in [false, true] {
            let mut rect = None;
            let _ = frames(vec![vec![]], |ui| {
                let p = Palette::of(ui.ctx());
                rect =
                    Some(row_primary_button(ui, &p, "远程控制", ControlSize::Small, hot, 0.).rect);
            });
            let target = rect.map(|r| r.center()).unwrap();
            let clicks = frames(vec![vec![], click_at(target), vec![]], |ui| {
                let p = Palette::of(ui.ctx());
                row_primary_button(ui, &p, "远程控制", ControlSize::Small, hot, 0.).clicked()
            });
            assert_eq!(
                clicks.iter().filter(|c| **c).count(),
                1,
                "hot={hot}：点一次报告一次"
            );
        }
    }

    #[test]
    fn a_truncated_pill_is_narrower_than_the_full_one_and_keeps_the_dot() {
        let mut widths = Vec::new();
        frame(false, |ui| {
            let p = Palette::of(ui.ctx());
            widths.push(
                pill_within(
                    ui,
                    &p,
                    "已连接 · 直连 · 丢包 6%",
                    Signal::Relay,
                    f32::INFINITY,
                )
                .rect
                .width(),
            );
            widths.push(
                pill_within(ui, &p, "已连接 · 直连 · 丢包 6%", Signal::Relay, 60.0)
                    .rect
                    .width(),
            );
        });
        assert!(widths[1] < widths[0], "截断后更窄：{widths:?}");
        assert!(widths[1] <= 60.0 + space::S12 * 2.0 + size::DOT + space::S8 + 1.0);
    }

    #[test]
    fn palettes_follow_the_theme_and_widgets_render() {
        for dark in [false, true] {
            frame(dark, |ui| {
                let p = Palette::of(ui.ctx());
                assert_eq!(p.dark, dark);
                assert_eq!(ui.visuals().panel_fill, p.bg);
                let _ = page_title(ui, "设备");
                panel(ui, &p, |ui| {
                    section_title(ui, "这台电脑", |ui| {
                        for signal in [Signal::Direct, Signal::Relay, Signal::Problem, Signal::Idle]
                        {
                            let _ = pill(ui, &p, "等别人连接", signal);
                        }
                    });
                    let _ = muted(ui, &p, "说明");
                    let mut on = false;
                    let _ = toggle(ui, &p, &mut on, "允许别人连接", true);
                    let _ = toggle(ui, &p, &mut on, "允许别人连接", false);
                    for size in [ControlSize::Large, ControlSize::Medium, ControlSize::Small] {
                        let _ = icon_button(ui, &p, icon::COPY, "复制", size);
                        let _ = primary_button(ui, &p, "连接", size, true);
                        let _ = primary_button(ui, &p, "连接", size, false);
                        let _ = secondary_button(ui, &p, "只传文件", size, true);
                        let _ = secondary_button(ui, &p, "只传文件", size, false);
                        let _ = danger_button(ui, &p, "结束", size);
                    }
                    let _ = link_button(ui, &p, "取消");
                    let _ = nav_item(ui, &p, icon::GEAR_SIX, "设置", true);
                    let _ = nav_item(ui, &p, icon::GEAR_SIX, "设置", false);
                    let mut value = String::new();
                    let _ = big_input(ui, &p, &mut value, "设备码", false);
                    let _ = brand_mark(ui, &p, font::ICON_LARGE);
                    let _ = dot(ui, &p, Signal::Idle);
                    ui.label(spaced(
                        "482 193 507",
                        font::CODE,
                        Weight::Semibold,
                        font::CODE_TRACKING,
                        p.ink,
                    ));
                    let mut tab = 1;
                    assert!(!segmented(ui, &p, &mut tab, &[(0, "最近"), (1, "收藏")]));
                    assert_eq!(tab, 1);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        assert!(!segmented(ui, &p, &mut tab, &[(0, "最近"), (1, "收藏")]));
                    });
                    empty_state(ui, &p, icon::STAR, "还没有收藏");
                    notice(ui, &p, Signal::Relay, |ui, colors| {
                        ui.colored_label(colors.text, "正在走中继");
                    });
                });
            });
        }
    }

    /// 点一下开关就切换；不能点的开关不动。键盘焦点和鼠标停留的画法也走一遍。
    #[test]
    fn toggle_flips_on_click_and_ignores_clicks_when_disabled() {
        for (enabled, expected) in [(true, true), (false, false)] {
            let ctx = egui::Context::default();
            let _ = install(&ctx);
            let mut on = false;
            let rect = std::cell::Cell::new(egui::Rect::NOTHING);
            let run = |events: Vec<egui::Event>, on: &mut bool| {
                let input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let p = Palette::of(ui.ctx());
                        let r = toggle(ui, &p, on, "允许别人连接", enabled);
                        rect.set(r.rect);
                        r.request_focus();
                        let _ = primary_button(ui, &p, "连接", ControlSize::Large, true);
                    });
                });
            };
            run(Vec::new(), &mut on);
            let pos = rect.get().center();
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            run(vec![egui::Event::PointerMoved(pos), button(true)], &mut on);
            run(vec![button(false)], &mut on);
            assert_eq!(on, expected, "enabled={enabled}");
        }
    }

    /// 点分段选择里没选中的那一段：换过去，并报告变了。
    #[test]
    fn segmented_switches_on_click() {
        let ctx = egui::Context::default();
        let _ = install(&ctx);
        let mut tab = 0;
        let mut changed = false;
        let right = std::cell::Cell::new(Pos2::ZERO);
        let mut run = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let p = Palette::of(ui.ctx());
                    let row = ui
                        .horizontal(|ui| segmented(ui, &p, &mut tab, &[(0, "最近"), (1, "收藏")]));
                    changed |= row.inner;
                    // 第二段在槽的右半边
                    let slot = row.response.rect;
                    right.set(egui::pos2(slot.right() - space::S20, slot.center().y));
                });
            });
        };
        run(Vec::new());
        let pos = right.get();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(vec![egui::Event::PointerMoved(pos), button(true)]);
        run(vec![button(false)]);
        assert!(changed);
        assert_eq!(tab, 1);
    }

    /// 鼠标停在主按钮上时盖一层浅色。
    #[test]
    fn solid_buttons_show_hover() {
        let ctx = egui::Context::default();
        let _ = install(&ctx);
        let mut rect = egui::Rect::NOTHING;
        let mut hovered = false;
        for _ in 0..3 {
            let input = egui::RawInput {
                events: vec![egui::Event::PointerMoved(rect.center())],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let p = Palette::of(ui.ctx());
                    let r = primary_button(ui, &p, "连接", ControlSize::Large, true);
                    rect = r.rect;
                    hovered = r.hovered();
                });
            });
        }
        assert!(hovered);
    }

    /// 文字和它的底色对比度不低于 4.5:1（WCAG AA），两套配色都要过。
    #[test]
    fn text_contrast_is_at_least_aa_in_both_palettes() {
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 0.01);
        for p in [Palette::LIGHT, Palette::DARK] {
            let mut pairs = vec![
                ("墨/底", p.ink, p.bg),
                ("墨/面", p.ink, p.surface),
                ("墨/停留", p.ink, p.hover),
                ("墨/槽", p.ink, p.track),
                ("主按钮", p.on_ink, p.ink),
                ("撤销", p.inverse_link(), p.ink),
                ("次要/底", p.muted, p.bg),
                ("次要/面", p.muted, p.surface),
                ("次要/停留", p.muted, p.hover),
                ("次要/槽", p.muted, p.track),
                ("链接/底", p.link(), p.bg),
                ("链接/面", p.link(), p.surface),
                ("主色按钮", p.on_accent, p.accent.solid),
                ("选中项", p.accent.text, p.accent.soft),
                ("操作文字/面", p.accent.text, p.surface),
                ("危险按钮", ON_DANGER, p.danger_fill),
            ];
            for signal in [Signal::Direct, Signal::Relay, Signal::Problem, Signal::Idle] {
                let c = p.signal(signal);
                pairs.push(("状态标签", c.text, c.soft));
                pairs.push(("状态文字/面", c.text, p.surface));
                pairs.push(("状态文字/底", c.text, p.bg));
            }
            for (what, fg, bg) in pairs {
                let ratio = contrast(fg, bg);
                assert!(ratio >= 4.5, "dark={} {what}: {ratio:.2}", p.dark);
            }
            // 不能点的控件不在 4.5:1 的要求之内（WCAG 1.4.3 把停用的控件排除在外），
            // 设计稿的取值在底色上是 4.4:1；这里只要求还认得出字（3:1）
            for bg in [p.bg, p.track] {
                assert!(contrast(p.disabled, bg) >= 3.0, "dark={} 不能点", p.dark);
                assert!(
                    contrast(p.muted, p.surface) >= 3.0,
                    "dark={} 单选圈",
                    p.dark
                );
            }
            // 焦点环、主色的槽和进度要和底色分得开（3:1）
            for color in [p.ring, p.accent.solid] {
                assert!(contrast(color, p.surface) >= 3.0, "dark={} 主色", p.dark);
            }
            // 圆点、图标这类图形要和底色分得开（WCAG 1.4.11：3:1）
            for signal in [Signal::Direct, Signal::Relay, Signal::Problem, Signal::Idle] {
                let ratio = contrast(p.signal(signal).solid, p.surface);
                assert!(ratio >= 3.0, "dark={} {signal:?}: {ratio:.2}", p.dark);
            }
        }
    }

    #[test]
    fn field_edges_and_control_states_remain_legible_in_both_palettes() {
        for p in [Palette::LIGHT, Palette::DARK] {
            // 云白界面用浅边框，输入框靠悬停和焦点的边色区分；边框仍要比分隔线重。
            for bg in [p.bg, p.surface, p.row_hover] {
                assert!(contrast(p.line_strong, bg) > contrast(p.line, bg));
                assert!(contrast(p.ring, bg) >= 3.0, "field focus, dark={}", p.dark);
                assert!(
                    contrast(p.disabled, bg) >= 3.0,
                    "disabled text, dark={}",
                    p.dark
                );
            }
            for bg in [p.hover, p.accent.soft] {
                assert!(contrast(p.accent.text, bg) >= 4.5);
                assert!(contrast(p.ring, bg) >= 3.0);
            }
        }
    }

    #[test]
    fn tokens_are_consistent() {
        assert_eq!(Weight::Regular.family(), FontFamily::Proportional);
        assert_ne!(Weight::Medium.family(), Weight::Semibold.family());
        assert_eq!(font_id(font::BODY, Weight::Regular).size, font::BODY);
        assert!(ControlSize::Large.height() > ControlSize::Medium.height());
        assert!(ControlSize::Medium.height() > ControlSize::Small.height());
        assert!(ControlSize::Large.padding() > ControlSize::Small.padding());
        assert!(ControlSize::Medium.font() > ControlSize::Small.font());
        assert_eq!(pad(space::S28, space::S24), Margin::symmetric(28, 24));
        assert_eq!(Palette::LIGHT.signal(Signal::Relay), Palette::LIGHT.relay);
        assert_ne!(Palette::LIGHT.link(), Palette::DARK.link());
        assert!(icon::ALL.contains(&icon::COPY));
    }

    #[test]
    fn appearance_is_saved_and_applied() {
        let dir = std::env::temp_dir().join(format!("peerdesk-appearance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Appearance::load(&dir), Appearance::System);
        for a in [Appearance::Light, Appearance::Dark, Appearance::System] {
            a.save(&dir).unwrap();
            assert_eq!(Appearance::load(&dir), a);
        }
        let ctx = egui::Context::default();
        Appearance::Dark.apply(&ctx);
        assert_eq!(ctx.theme(), Theme::Dark);
        Appearance::Light.apply(&ctx);
        assert_eq!(ctx.theme(), Theme::Light);
        Appearance::System.apply(&ctx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn colors_blend_and_palettes_differ() {
        assert_eq!(lerp(Color32::BLACK, Color32::WHITE, 0.0), Color32::BLACK);
        assert_eq!(lerp(Color32::BLACK, Color32::WHITE, 1.0), Color32::WHITE);
        assert_eq!(lerp(Color32::BLACK, Color32::WHITE, 5.0), Color32::WHITE);
        assert_ne!(Palette::LIGHT.bg, Palette::DARK.bg);
        assert!(!visuals(&Palette::LIGHT).dark_mode);
        assert!(visuals(&Palette::DARK).dark_mode);
    }
}
