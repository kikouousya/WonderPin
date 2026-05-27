use windows::Win32::Foundation::RECT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderButton {
    Pin,
    Mode,
    AlwaysOnTop,
    Ungroup,
    Minimize,
    Maximize,
    Close,
}

#[derive(Debug, Clone)]
pub struct HeaderBarLayout {
    pub width: i32,
    pub height: i32,
    pub left_pad: i32,
    pub right_pad: i32,
    pub button_w: i32,
    pub button_h: i32,
    pub button_gap: i32,
    pub top_pad: i32,
    /// When true, the Pin and Mode buttons are hidden and the title
    /// expands to fill the reclaimed space.
    pub minimized: bool,
}

impl Default for HeaderBarLayout {
    fn default() -> Self {
        Self {
            width: 164,
            height: 30,
            left_pad: 6,
            right_pad: 6,
            button_w: 22,
            button_h: 22,
            button_gap: 4,
            top_pad: 4,
            minimized: false,
        }
    }
}

impl HeaderBarLayout {
    pub fn pin_rect(&self) -> RECT {
        if self.minimized {
            return rect(0, 0, 0, 0);
        }
        rect(self.left_pad, self.top_pad, self.button_w, self.button_h)
    }

    pub fn mode_rect(&self) -> RECT {
        if self.minimized {
            return rect(0, 0, 0, 0);
        }
        rect(
            self.left_pad + self.button_w + self.button_gap,
            self.top_pad,
            self.button_w,
            self.button_h,
        )
    }

    pub fn close_rect(&self) -> RECT {
        let x = self.width - self.right_pad - self.button_w;
        rect(x, self.top_pad, self.button_w, self.button_h)
    }

    pub fn maximize_rect(&self) -> RECT {
        let x = self.width - self.right_pad - self.button_w * 2 - self.button_gap;
        rect(x, self.top_pad, self.button_w, self.button_h)
    }

    pub fn minimize_rect(&self) -> RECT {
        let x = self.width - self.right_pad - self.button_w * 3 - self.button_gap * 2;
        rect(x, self.top_pad, self.button_w, self.button_h)
    }

    pub fn ungroup_rect(&self) -> RECT {
        let x = self.width - self.right_pad - self.button_w * 4 - self.button_gap * 3;
        rect(x, self.top_pad, self.button_w, self.button_h)
    }

    pub fn always_on_top_rect(&self) -> RECT {
        let x = if self.minimized {
            self.left_pad
        } else {
            self.left_pad + (self.button_w + self.button_gap) * 2
        };
        rect(x, self.top_pad, self.button_w, self.button_h)
    }

    pub fn title_rect(&self) -> RECT {
        let l = self.always_on_top_rect().right + 8;
        let r = self.ungroup_rect().left - 8;
        rect(l, self.top_pad, (r - l).max(12), self.button_h)
    }

    pub fn hit_button(&self, x: i32, y: i32) -> Option<HeaderButton> {
        if !self.minimized {
            if contains(&self.pin_rect(), x, y) {
                return Some(HeaderButton::Pin);
            }
            if contains(&self.mode_rect(), x, y) {
                return Some(HeaderButton::Mode);
            }
        }
        if contains(&self.always_on_top_rect(), x, y) {
            return Some(HeaderButton::AlwaysOnTop);
        }
        if contains(&self.ungroup_rect(), x, y) {
            return Some(HeaderButton::Ungroup);
        }
        if contains(&self.minimize_rect(), x, y) {
            return Some(HeaderButton::Minimize);
        }
        if contains(&self.maximize_rect(), x, y) {
            return Some(HeaderButton::Maximize);
        }
        if contains(&self.close_rect(), x, y) {
            return Some(HeaderButton::Close);
        }
        None
    }
}

pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

pub fn contains(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}
