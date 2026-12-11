//! The private output is only visible through GPUI's snapshot. Keep a
//! document's select menu in that same widget tree so it can be drawn and
//! receive input inside the tab.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use webkit6::{OptionMenu, prelude::WebViewExt as _};

pub(super) struct Options {
    overlay: gtk::Overlay,
    view: gtk::glib::WeakRef<webkit6::WebView>,
    shown: RefCell<Option<Shown>>,
}

struct Shown {
    menu: OptionMenu,
    frame: gtk::Frame,
    list: gtk::ListBox,
}

impl Options {
    pub fn new(overlay: &gtk::Overlay, view: &webkit6::WebView) -> Rc<Self> {
        let options = Rc::new(Self {
            overlay: overlay.clone(),
            view: view.downgrade(),
            shown: RefCell::default(),
        });

        let weak = Rc::downgrade(&options);
        view.connect_show_option_menu(move |_, menu, rectangle| {
            if let Some(options) = weak.upgrade() {
                options.open(menu, rectangle);
                true
            } else {
                false
            }
        });

        let weak = Rc::downgrade(&options);
        let outside = gtk::GestureClick::new();
        outside.set_propagation_phase(gtk::PropagationPhase::Capture);
        outside.connect_pressed(move |_, _, x, y| {
            if let Some(options) = weak.upgrade()
                && options.outside(x, y)
            {
                options.close();
            }
        });
        overlay.add_controller(outside);

        options
    }

    fn open(self: &Rc<Self>, menu: &OptionMenu, anchor: &gtk::gdk::Rectangle) {
        self.close();
        let list = gtk::ListBox::builder()
            .activate_on_single_click(true)
            .build();
        let mut selected = None;
        let mut indices = Vec::new();
        for index in 0..menu.n_items() {
            let Some(mut item) = menu.item(index) else {
                continue;
            };
            let label = gtk::Label::builder()
                .label(item.label().as_deref().unwrap_or_default())
                .xalign(0.)
                .margin_start(if item.is_group_child() { 16 } else { 8 })
                .margin_end(8)
                .margin_top(3)
                .margin_bottom(3)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let enabled = item.is_enabled() && !item.is_group_label();
            let row = gtk::ListBoxRow::builder()
                .activatable(enabled)
                .selectable(enabled)
                .sensitive(enabled)
                .child(&label)
                .build();
            if item.is_selected() {
                selected = Some(row.clone());
            }
            list.append(&row);
            indices.push(index);
        }
        let menu_for_choice = menu.clone();
        let view = self.view.clone();
        list.connect_row_activated(move |_, row| {
            if let Some(index) = indices.get(row.index() as usize) {
                menu_for_choice.activate_item(*index);
                menu_for_choice.close();
                if let Some(view) = view.upgrade() {
                    view.grab_focus();
                }
            }
        });
        let width = anchor.width().max(120).min(self.overlay.width().max(1));
        let (_, natural_height, _, _) = list.measure(gtk::Orientation::Vertical, width);
        let height = natural_height.clamp(1, self.overlay.height().clamp(1, 240));
        let below = anchor.y() + anchor.height();
        let y = if below + height <= self.overlay.height() {
            below
        } else {
            anchor.y() - height
        };
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .width_request(width)
            .height_request(height)
            .child(&list)
            .build();
        let frame = gtk::Frame::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(anchor.x().clamp(0, (self.overlay.width() - width).max(0)))
            .margin_top(y.clamp(0, (self.overlay.height() - height).max(0)))
            .child(&scroll)
            .build();
        frame.add_css_class("background");

        let weak = Rc::downgrade(self);
        menu.connect_close(move |menu| {
            if let Some(options) = weak.upgrade() {
                let current = options.shown.borrow();
                if current.as_ref().is_some_and(|shown| &shown.menu == menu) {
                    drop(current);
                    options.remove();
                }
            }
        });
        self.shown.replace(Some(Shown {
            menu: menu.clone(),
            frame: frame.clone(),
            list: list.clone(),
        }));
        self.overlay.add_overlay(&frame);
        self.overlay.set_clip_overlay(&frame, true);
        if let Some(row) = selected {
            list.select_row(Some(&row));
            row.grab_focus();
        } else {
            list.grab_focus();
        }
    }

    pub fn close(&self) {
        if let Some(menu) = self.remove() {
            menu.close();
        }
    }

    pub fn handle_key(&self, key: &str) -> bool {
        let Some(list) = self.shown.borrow().as_ref().map(|shown| shown.list.clone()) else {
            return false;
        };
        let selected = list.selected_row();
        match key {
            "up" | "down" => {
                let step = if key == "up" { -1 } else { 1 };
                let mut index = selected.map_or(-1, |row| row.index()) + step;
                while let Some(row) = list.row_at_index(index) {
                    if row.is_selectable() {
                        list.select_row(Some(&row));
                        row.grab_focus();
                        break;
                    }
                    index += step;
                }
            }
            "enter" | "space" => {
                if let Some(row) = selected {
                    list.emit_by_name::<()>("row-activated", &[&row]);
                }
            }
            "escape" | "tab" => {
                self.close();
                if let Some(view) = self.view.upgrade() {
                    view.grab_focus();
                }
                return key == "escape";
            }
            _ => {}
        }
        true
    }

    #[cfg(test)]
    pub fn is_shown(&self) -> bool {
        self.shown.borrow().is_some()
    }

    fn outside(&self, x: f64, y: f64) -> bool {
        self.shown.borrow().as_ref().is_some_and(|shown| {
            shown
                .frame
                .compute_bounds(&self.overlay)
                .is_some_and(|bounds| {
                    !bounds.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
                })
        })
    }

    fn remove(&self) -> Option<OptionMenu> {
        let shown = self.shown.borrow_mut().take()?;
        self.overlay.remove_overlay(&shown.frame);
        Some(shown.menu)
    }
}
