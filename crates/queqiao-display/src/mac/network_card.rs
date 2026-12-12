//! Scrollable server list inside the native Network submenu. The menu still tracks outside clicks
//! and Escape. The custom view owns only its own scrolling, painting and clicks.
use super::*;
use crate::relay_picker::{self, Paint, Picker};
use objc2_app_kit::{NSEvent, NSResponder};

struct State {
    chosen: Arc<Chosen>,
    picker: RefCell<Picker>,
    scheduled: Cell<bool>,
    wheel: Cell<f64>,
}

define_class!(
    // SAFETY: NSView's designated initializer is called below. All drawing
    // and menu operations stay on AppKit's main thread.
    #[unsafe(super(NSView,NSResponder,NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "QueqiaoRelayCard"]
    #[ivars = State]
    struct Card;
    impl Card {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self)->bool{true}

        #[unsafe(method(drawRect:))]
        fn draw_card(&self,_dirty:NSRect){
            if let Ok(mut p)=self.ivars().picker.try_borrow_mut(){p.tick(); p.paint(draw); }
            self.schedule();
        }

        #[unsafe(method(updateReadings:))]
        fn update_readings(&self,_sender:Option<&AnyObject>){
            self.ivars().scheduled.set(false);
            if self.window().is_none()||!self.ivars().chosen.open.load(Ordering::Relaxed){return;}
            if self.ivars().picker.borrow_mut().tick(){self.setNeedsDisplay(true);}
            self.schedule();
        }

        #[unsafe(method(mouseDown:))]
        fn press(&self,event:&NSEvent){
            let (x,y)=self.place(event);
            self.ivars().picker.borrow_mut().press(x,y);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn drag(&self,event:&NSEvent){
            let (x,y)=self.place(event);
            self.ivars().picker.borrow_mut().pointer(x,y);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn release(&self,event:&NSEvent){
            let (x,y)=self.place(event);
            let action=self.ivars().picker.borrow_mut().release(x,y);
            // SAFETY: queried on the main thread while the owning menu tracks this item.
            let menu=self.enclosingMenuItem().and_then(|item| unsafe {item.menu()});
            if let relay_picker::Result::Choose(id)=action {
                self.ivars().chosen.push(Choice::Menu(id));
            }
            if action!=relay_picker::Result::Stay {
                if let Some(m)=menu{m.cancelTracking();}
                return;
            }
            let height=self.ivars().picker.borrow().height() as f64;
            if self.frame().size.height!=height{
                self.setFrameSize(NSSize::new(relay_picker::WIDTH as f64,height));
                if let Some(m)=menu{m.update();}
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll(&self,event:&NSEvent){
            let wheel=&self.ivars().wheel;
            let delta=event.scrollingDeltaY();
            let total=wheel.get()-if event.hasPreciseScrollingDeltas(){delta/26.0}else{delta};
            let rows=total.trunc();
            wheel.set(total-rows);
            if rows!=0.0{
                self.ivars().picker.borrow_mut().scroll(rows as i32);
                self.setNeedsDisplay(true);
            }
        }
    }
    unsafe impl NSObjectProtocol for Card {}
);

impl Card {
    fn place(&self, e: &NSEvent) -> (i32, i32) {
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        (p.x.floor() as i32, p.y.floor() as i32)
    }
    fn schedule(&self) {
        if self.ivars().scheduled.replace(true) {
            return;
        }
        let modes = NSArray::from_retained_slice(&[NSString::from_str("kCFRunLoopCommonModes")]);
        // SAFETY: updateReadings: accepts an optional object. This is a one-shot
        // callback in common modes so it also runs while a submenu is tracking.
        let _: () = unsafe {
            msg_send![self,performSelector:sel!(updateReadings:),withObject:Option::<&AnyObject>::None,afterDelay:0.75f64,inModes:&*modes]
        };
    }
}

fn draw(op: Paint) {
    let area = |[x, y, w, h]: [i32; 4]| {
        NSRect::new(
            NSPoint::new(x as f64, y as f64),
            NSSize::new(w as f64, h as f64),
        )
    };
    let color = |rgb: u32| {
        NSColor::colorWithSRGBRed_green_blue_alpha(
            ((rgb >> 16) & 255) as f64 / 255.,
            ((rgb >> 8) & 255) as f64 / 255.,
            (rgb & 255) as f64 / 255.,
            1.,
        )
    };
    // SAFETY: AppKit drawing only from drawRect:, with a live graphics context.
    unsafe {
        match op {
            Paint::Box(b, r, c) => {
                color(c).setFill();
                let path: Retained<AnyObject> = msg_send![objc2::class!(NSBezierPath),bezierPathWithRoundedRect:area(b),xRadius:r as f64,yRadius:r as f64];
                let _: () = msg_send![&*path, fill];
            }
            Paint::Label(b, s, face, align, c) => {
                let title = NSMutableAttributedString::initWithString(
                    NSMutableAttributedString::alloc(),
                    &NSString::from_str(&s),
                );
                let range = NSRange::new(0, title.length());
                use relay_picker::Face;
                let font = match face {
                    Face::Heading => NSFont::boldSystemFontOfSize(12.),
                    Face::Detail => NSFont::systemFontOfSize(12.),
                    Face::Metric => NSFont::boldSystemFontOfSize(13.),
                    Face::Label => NSFont::systemFontOfSize(13.),
                    Face::Symbol => NSFont::systemFontOfSize(16.),
                };
                title.addAttribute_value_range(NSFontAttributeName, &font, range);
                title.addAttribute_value_range(NSForegroundColorAttributeName, &color(c), range);
                if face == Face::Detail {
                    let _: () = msg_send![&*title,drawInRect:area(b)];
                    return;
                }
                let size: NSSize = msg_send![&*title, size];
                let mut rect = area(b);
                let dx = (rect.size.width - size.width).max(0.);
                rect.origin.x += match align {
                    -1 => 0.,
                    1 => dx,
                    _ => dx / 2.,
                };
                rect.origin.y += ((rect.size.height - size.height) / 2.).max(0.);
                rect.size.height = size.height.ceil();
                let _: () = msg_send![&*title,drawInRect:rect];
            }
        }
    }
}

pub(super) fn submenu(
    network: &crate::RelayMenu,
    items: &[PanelItem],
    checks: &HashMap<u16, bool>,
    target: &MenuTarget,
    mtm: MainThreadMarker,
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(""));
    menu.setAutoenablesItems(false);
    let p = Picker::new(
        network,
        items,
        |id| checks.get(&id).copied().unwrap_or(false),
        target.ivars().card_limit,
        |text| text.lines().count() as i32 * 17,
    );
    let frame = NSRect::new(
        NSPoint::new(0., 0.),
        NSSize::new(relay_picker::WIDTH as f64, p.height() as f64),
    );
    let this = Card::alloc(mtm).set_ivars(State {
        chosen: target.ivars().chosen.clone(),
        picker: RefCell::new(p),
        scheduled: Cell::new(false),
        wheel: Cell::new(0.),
    });
    // SAFETY: NSView's designated initializer.
    let view: Retained<Card> = unsafe { msg_send![super(this),initWithFrame:frame] };
    let entry = plain(queqiao_core::text::tr("Network"), mtm);
    entry.setView(Some(&view));
    menu.addItem(&entry);
    menu
}
