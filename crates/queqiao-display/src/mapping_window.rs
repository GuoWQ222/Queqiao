//! Win32 adapter for the port mapping grid. The form owns real keyboard-accessible
//! buttons and edit boxes. Each owner-drawn button shows its portion of the common canvas.
use crate::forms::{self, Form, Kind};
use crate::main_window::{
    CENTRED, LINE, fill, font, outlined, px, rect, rounded, text, text_width,
};
use crate::mapping::*;
use queqiao_core::text::trf;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_NOFOCUSRECT};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::{DefSubclassProc, GetWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

const FIRST_BUTTON: u16 = 1000;
const FIRST_FIELD: u16 = 600;
const EDITED: u16 = 610;

// The session also pumps this thread's queue. Route keys from either pump through
// the same dialog navigation, including Enter when focus is in an edit.
pub(crate) fn key_message(msg: &MSG) -> bool {
    if !(WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message) {
        return false;
    }
    unsafe {
        let root = GetAncestor(msg.hwnd, GA_ROOT);
        if !GetWindowSubclass(root, Some(paint), 1, None).as_bool() {
            return false;
        }
        if msg.message == WM_KEYDOWN
            && msg.wParam.0 == 13
            && (i32::from(FIRST_FIELD)..i32::from(FIRST_FIELD) + 4)
                .contains(&GetDlgCtrlID(msg.hwnd))
        {
            forms::push_action(root, 1);
            return true;
        }
        IsDialogMessageW(root, msg).as_bool()
    }
}

struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    edit_font: HFONT,
    scale: f64,
    width: i32,
    height: i32,
    draggable: bool,
}

impl Canvas {
    fn new(hwnd: HWND, width: i32, height: i32, draggable: bool) -> Result<Self> {
        unsafe {
            let scale = f64::from(GetDpiForWindow(hwnd).max(96)) / 96.0;
            let screen = GetDC(Some(hwnd));
            let dc = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, px(width, scale), px(height, scale));
            ReleaseDC(Some(hwnd), screen);
            if dc.is_invalid() || bitmap.is_invalid() {
                let _ = DeleteDC(dc);
                let _ = DeleteObject(bitmap.into());
                return Err(windows::core::Error::from_thread());
            }
            let previous = SelectObject(dc, bitmap.into());
            Ok(Self {
                dc,
                bitmap,
                previous,
                edit_font: font(15, 400, crate::update_window::face(), scale),
                scale, width, height, draggable,
            })
        }
    }

    fn render(&self, scene: &Scene) {
        let dc = self.dc;
        let s = self.scale;
        let bgr = |rgb: u32| ((rgb & 255) << 16) | (rgb & 0xff00) | (rgb >> 16);
        for shape in &scene.shapes {
            match shape {
                Shape::Box([x, y, w, h], radius, color, edge) => {
                    let area = rect(*x, *y, *w, *h, s);
                    if *radius == 0 {
                        fill(dc, &area, bgr(*color));
                    } else {
                        outlined(dc, &area, px(2 * radius, s), bgr(*color), bgr(*edge));
                    }
                }
                Shape::Text([x, y, w, h], value, size, color, bold, centered) => {
                    let face = font(
                        *size,
                        if *bold { 600 } else { 400 },
                        crate::update_window::face(),
                        s,
                    );
                    let flags = if *centered {
                        CENTRED
                    } else if !bold && *w >= 400 && *h > 32 {
                        DT_WORDBREAK.0
                    } else {
                        LINE
                    };
                    text(dc, value, rect(*x, *y, *w, *h, s), face, bgr(*color), flags);
                    unsafe {
                        let _ = DeleteObject(face.into());
                    }
                }
                Shape::Line(points, color, width) => unsafe {
                    let pen = CreatePen(PS_SOLID, px(*width, s), COLORREF(bgr(*color)));
                    let previous = SelectObject(dc, pen.into());
                    let points: Vec<_> = points
                        .iter()
                        .map(|(x, y)| POINT {
                            x: px(*x, s),
                            y: px(*y, s),
                        })
                        .collect();
                    let _ = Polyline(dc, &points);
                    SelectObject(dc, previous);
                    let _ = DeleteObject(pen.into());
                },
                Shape::RuleTitle([x, y, w, h], label, ink, signal) => {
                    let face = font(20, 600, crate::update_window::face(), s);
                    let mut area = rect(*x, *y, *w, *h, s);
                    let gap = px(17, s);
                    let room = area.right - area.left - gap;
                    let width = (text_width(dc, label, face) + px(2, s)).min(room);
                    area.left += (room - width) / 2;
                    let mut dot = area;
                    dot.right = dot.left + px(9, s);
                    dot.top = (area.top + area.bottom - px(9, s)) / 2;
                    dot.bottom = dot.top + px(9, s);
                    rounded(dc, &dot, px(9, s), bgr(*signal));
                    area.left += gap;
                    text(dc, label, area, face, bgr(*ink), LINE);
                    unsafe {
                        let _ = DeleteObject(face.into());
                    }
                }
            }
        }
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteObject(self.edit_font.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

unsafe extern "system" fn paint(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    let canvas = unsafe { &*(data as *const Canvas) };
    unsafe {
        match msg {
            WM_COMMAND if wp.0 >> 16 == EN_CHANGE as usize => {
                forms::push_action(hwnd, EDITED);
                LRESULT(0)
            }
            WM_PAINT | WM_PRINTCLIENT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = if msg == WM_PAINT {
                    BeginPaint(hwnd, &mut ps)
                } else {
                    HDC(wp.0 as *mut _)
                };
                let _ = BitBlt(
                    dc,
                    0,
                    0,
                    px(canvas.width, canvas.scale),
                    px(canvas.height, canvas.scale),
                    Some(canvas.dc),
                    0,
                    0,
                    SRCCOPY,
                );
                if msg == WM_PAINT {
                    let _ = EndPaint(hwnd, &ps);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_DRAWITEM => {
                let item = &*(lp.0 as *const DRAWITEMSTRUCT);
                let mut origin = POINT::default();
                let _ = MapWindowPoints(
                    Some(item.hwndItem),
                    Some(hwnd),
                    std::slice::from_mut(&mut origin),
                );
                let r = item.rcItem;
                let _ = BitBlt(
                    item.hDC,
                    0,
                    0,
                    r.right,
                    r.bottom,
                    Some(canvas.dc),
                    origin.x,
                    origin.y,
                    SRCCOPY,
                );
                if item.itemState.0 & ODS_FOCUS.0 != 0 && item.itemState.0 & ODS_NOFOCUSRECT.0 == 0
                {
                    let mut focus = r;
                    let _ = InflateRect(&mut focus, -4, -4);
                    let _ = DrawFocusRect(item.hDC, &focus);
                }
                LRESULT(1)
            }
            WM_NCHITTEST => {
                let mut p = POINT {
                    x: lp.0 as i16 as i32,
                    y: (lp.0 >> 16) as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut p);
                if canvas.draggable && p.y >= 0 && p.y < px(54, canvas.scale) && p.x < px(WIDTH - 40, canvas.scale) {
                    LRESULT(HTCAPTION as isize)
                } else {
                    DefSubclassProc(hwnd, msg, wp, lp)
                }
            }
            _ => DefSubclassProc(hwnd, msg, wp, lp),
        }
    }
}

pub struct MappingWindow {
    // The subclass's canvas must outlive the HWND.
    form: Form,
    canvas: Box<Canvas>,
    state: State,
    buttons: Vec<(Button, HWND)>,
    first_id: u16,
    fields: Vec<HWND>,
    failed: bool,
}
impl MappingWindow {
    pub fn new(device: &str) -> Result<Self> {
        let title = trf("TCP port mapping · {name}", &[("name", device)]);
        let form = Form::create(&title, WIDTH, HEIGHT, Kind::ScreenNotice)?;
        let canvas = Box::new(Canvas::new(form.hwnd, WIDTH, HEIGHT, true)?);
        let mut win = Self {
            form,
            canvas,
            state: State::new(device),
            buttons: Vec::new(),
            first_id: FIRST_BUTTON,
            fields: Vec::new(),
            failed: false,
        };
        let hwnd = win.form.hwnd;
        unsafe {
            if !SetWindowSubclass(
                hwnd,
                Some(paint),
                1,
                (&*win.canvas as *const Canvas) as usize,
            )
            .as_bool()
            {
                return Err(windows::core::Error::from_thread());
            }
        }
        win.refresh()?;
        win.form.show();
        Ok(win)
    }
    pub fn focus(&self) {
        self.form.show();
    }
    pub fn ready(&mut self, ready: bool) {
        if self.state.ready != ready {
            self.state.ready = ready;
            self.update();
        }
    }
    pub fn set_rows(&mut self, rows: Vec<MappingRow>) {
        if self.state.rows != rows {
            self.state.set_rows(rows);
            self.update();
        }
    }
    pub fn submitted(&mut self, result: std::result::Result<(), String>) {
        self.state.submitted(result);
        self.update();
    }
    fn update(&mut self) {
        if let Err(error) = self.refresh() {
            forms::show_error(&self.state.device, &error.to_string());
            self.failed = true;
        }
    }
    fn refresh(&mut self) -> Result<()> {
        let scene = Scene::layout(&self.state);
        self.canvas.render(&scene);
        if scene.fields.is_empty() {
            for hwnd in self.fields.drain(..) {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        } else if self.fields.is_empty() {
            let draft = &self.state.draft;
            for (i, area) in scene.fields.iter().enumerate() {
                let value = [&draft.name, &draft.local, &draft.host, &draft.port][i];
                let [x, y, w, _] = *area;
                let hwnd = self.form.control(
                    w!("EDIT"),
                    value,
                    WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
                    Default::default(),
                    FIRST_FIELD + i as u16,
                    [x + 8, y + 6, w - 16, 21],
                )?;
                unsafe {
                    SendMessageW(
                        hwnd,
                        WM_SETFONT,
                        Some(WPARAM(self.canvas.edit_font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }
                self.fields.push(hwnd);
            }
            unsafe {
                let _ = SetFocus(self.fields.first().copied());
            }
        }
        if !self.buttons.iter().map(|(b, _)| b).eq(&scene.buttons) {
            // A second queued click from the grid must never press the detail dialog's Remove button.
            self.first_id = self
                .first_id
                .checked_add(self.buttons.len() as u16)
                .filter(|id| *id < 0xffe0)
                .unwrap_or(FIRST_BUTTON);
            for (_, hwnd) in self.buttons.drain(..) {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            for (i, button) in scene.buttons.into_iter().enumerate() {
                let hwnd = self.form.control(
                    w!("BUTTON"),
                    &button.name,
                    WS_TABSTOP.0 | BS_OWNERDRAW as u32,
                    Default::default(),
                    self.first_id + i as u16,
                    button.area,
                )?;
                unsafe {
                    let _ = EnableWindow(hwnd, button.enabled);
                }
                self.buttons.push((button, hwnd));
            }
        }
        unsafe {
            let _ = RedrawWindow(
                Some(self.form.hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN,
            );
        }
        Ok(())
    }
    pub fn poll_action(&mut self) -> Option<MappingAction> {
        if self.failed {
            return Some(MappingAction::Close);
        }
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, Some(self.form.hwnd), 0, 0, PM_REMOVE).as_bool() {
                if !key_message(&msg) {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        let id = loop {
            let id = forms::take_action(self.form.hwnd)?;
            if id != EDITED {
                break id;
            }
            if !self.state.error.is_empty() {
                self.state.error.clear();
                self.update();
            }
        };
        let hit = match id {
            forms::CLOSED | forms::ID_CANCEL => Hit::Close,
            1 if self.state.pane == Pane::Add => Hit::Submit,
            _ => {
                self.buttons
                    .get(id.checked_sub(self.first_id)? as usize)
                    .filter(|(b, _)| b.enabled)?
                    .0
                    .hit
            }
        };
        if hit == Hit::Submit
            && let [name, local, host, port] = self.fields.as_slice()
        {
            self.state.draft = MappingDraft {
                name: forms::text_of(*name),
                local: forms::text_of(*local),
                host: forms::text_of(*host),
                port: forms::text_of(*port),
            };
        }
        let action = self.state.navigate(hit);
        self.update();
        action
    }
}

/// An owned popup. Polling it alongside the main window keeps the tray and consent prompts responsive.
pub(crate) struct DeviceTools {
    form: Form,
    canvas: Box<Canvas>,
    shade: HWND,
    owner: HWND,
    pub id: String,
    name: String,
    online: bool,
    buttons: Vec<(Hit, HWND)>,
}

impl DeviceTools {
    pub fn new(owner: HWND, device: &crate::MainDevice) -> Result<Self> {
        use crate::device_tools::{WIDTH, HEIGHT, scene};
        use queqiao_core::text::tr;
        let form = Form::create_owned(tr("Device tools"), WIDTH, HEIGHT, Kind::ScreenNotice, Some(owner))?;
        let canvas = Box::new(Canvas::new(form.hwnd, WIDTH, HEIGHT, false)?);
        let model=scene(&device.name,device.online);
        canvas.render(&model);
        let mut buttons=Vec::new();
        for (i,b) in model.buttons.iter().enumerate() {
            let hwnd=form.control(w!("BUTTON"),&b.name,WS_TABSTOP.0 | BS_OWNERDRAW as u32,Default::default(),FIRST_BUTTON+i as u16,b.area)?;
            unsafe {let _=EnableWindow(hwnd,b.enabled);}
            buttons.push((b.hit, hwnd));
        }
        // Attach the subclass only after all fallible child creation has finished.
        let shade=unsafe {
            use windows::Win32::Foundation::RECT;
            let mut parent=RECT::default();
            GetWindowRect(owner,&mut parent)?;
            let mut popup=RECT::default();
            GetWindowRect(form.hwnd,&mut popup)?;
            SetWindowPos(form.hwnd,None,(parent.left+parent.right-popup.right+popup.left)/2,
                (parent.top+parent.bottom-popup.bottom+popup.top)/2,0,0,SWP_NOSIZE|SWP_NOZORDER)?;
            let shade=CreateWindowExW(WS_EX_LAYERED|WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE,w!("STATIC"),w!(""),
                WS_POPUP|WINDOW_STYLE(4),parent.left,parent.top,parent.right-parent.left,parent.bottom-parent.top,
                Some(owner),None,None,None)?;
            if let Err(e)=SetLayeredWindowAttributes(shade,COLORREF(0),112,LWA_ALPHA) {
                let _=DestroyWindow(shade);return Err(e);
            }
            if !SetWindowSubclass(form.hwnd,Some(paint),1,(&*canvas as *const Canvas) as usize).as_bool() {
                let e=windows::core::Error::from_thread();let _=DestroyWindow(shade);return Err(e);
            }
            let _=EnableWindow(owner,false);
            let _=ShowWindow(shade,SW_SHOWNOACTIVATE);
            shade
        };
        form.show();
        Ok(Self{form,canvas,shade,owner,id:device.id.clone(),name:device.name.clone(),online:device.online,buttons})
    }
    pub fn hwnd(&self)->HWND {self.form.hwnd}
    pub fn refresh(&mut self,device:&crate::MainDevice) {
        if self.name==device.name && self.online==device.online {return;}
        self.name.clone_from(&device.name);self.online=device.online;
        let scene=crate::device_tools::scene(&self.name,self.online);
        self.canvas.render(&scene);
        unsafe {
            for ((_,hwnd),button) in self.buttons.iter().zip(&scene.buttons) {let _=EnableWindow(*hwnd,button.enabled);}
            let _=RedrawWindow(Some(self.form.hwnd),None,None,RDW_INVALIDATE|RDW_ALLCHILDREN);
        }
    }
    pub fn take(&self)->Option<Hit>{
        let id=forms::take_action(self.form.hwnd)?;
        match id {
            forms::CLOSED|forms::ID_CANCEL=>Some(Hit::Close),
            _=>self.buttons.get(id.checked_sub(FIRST_BUTTON)? as usize).map(|(hit,_)|*hit)
        }
    }
}
impl Drop for DeviceTools {
    fn drop(&mut self){unsafe {
        let _=DestroyWindow(self.shade);
        let _=EnableWindow(self.owner,true);
        let _=windows::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow(self.owner);
    }}
}
