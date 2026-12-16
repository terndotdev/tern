//! A private Wayland connection gives GTK4 a real surface, keyboard and
//! pointer without placing another window on the desktop. Only this tab's
//! GTK client can connect. The server does not forward anything to the host.

// GSK reads the renderer name as a raw C string. Setting that pointer
// through GObject needs `unsafe`, and the string outlives the display.
#![allow(unsafe_code)]

use std::collections::HashSet;
use std::os::fd::{AsFd as _, OwnedFd};
use std::time::{Duration, Instant};

use gtk::gdk;
use gtk::prelude::*;
use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, KeyState},
    delegate_compositor, delegate_data_device, delegate_output, delegate_seat, delegate_shm,
    delegate_xdg_shell,
    input::{
        Seat, SeatHandler, SeatState,
        keyboard::{FilterResult, KeyboardHandle, XkbConfig},
        pointer::{AxisFrame, ButtonEvent, CursorImageStatus, MotionEvent, PointerHandle},
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            EventLoop, Interest, Mode as PollMode, PostAction,
            channel::{self, Event, Sender},
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Client, Display as WaylandDisplay, ListeningSocket,
            backend::ClientData,
            protocol::{wl_buffer, wl_callback, wl_seat, wl_surface::WlSurface},
        },
    },
    utils::{SERIAL_COUNTER, Serial, Transform},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            self, BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
            SurfaceAttributes,
        },
        output::OutputHandler,
        selection::{
            SelectionHandler,
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            },
        },
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
        },
        shm::{ShmHandler, ShmState},
    },
};

const FRAME_INTERVAL: Duration = Duration::from_millis(16);

pub(super) struct Display {
    pub gtk: gdk::Display,
    // Kept after the GDK display so the connection is closed before the
    // worker sees the channel disconnect.
    commands: Sender<Command>,
}

impl Display {
    pub fn open() -> Option<Self> {
        let directory = tempfile::Builder::new()
            .prefix("tern-preview-")
            .tempdir()
            .ok()?;
        let socket = directory.path().join("display");
        let listener = ListeningSocket::bind_absolute(socket.clone()).ok()?;
        let (commands, receiver) = channel::channel();
        let (started, ready) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("tern-preview-display".into())
            .spawn(move || {
                if let Err(error) = serve(listener, receiver, started) {
                    eprintln!("tern preview display: {error}");
                }
            })
            .ok()?;
        ready.recv_timeout(Duration::from_secs(1)).ok()?;
        let gtk = gdk::Display::open(Some(socket.to_str()?))?;

        // GSK has looked up this per-display renderer selection since GTK
        // 4.0. The private output only advertises shared memory, so choose
        // Cairo before GTK tries to realize a GPU-backed surface here.
        // SAFETY: both strings have static storage. GObject borrows the raw
        // value and GTK reads it as a constant C string.
        unsafe {
            gtk::glib::gobject_ffi::g_object_set_data(
                gtk.as_ptr().cast(),
                c"gsk-renderer".as_ptr(),
                c"cairo".as_ptr().cast_mut().cast(),
            );
        }
        Some(Self { gtk, commands })
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        self.gtk.close();
    }
}

pub(super) enum Command {
    Resize(i32, i32),
    Focus(bool),
    Modifiers(gpui_kit::Modifiers),
    Key(u32, KeyState, gpui_kit::Modifiers),
    Pointer {
        point: (f64, f64),
        inside: bool,
        modifiers: gpui_kit::Modifiers,
        button: Option<(u32, ButtonState)>,
        scroll: Option<Scroll>,
    },
}

pub(super) enum Scroll {
    Pixels(f64, f64),
    Lines(f64, f64),
}

impl Scroll {
    fn axis_frame(self, time: u32) -> AxisFrame {
        let frame = AxisFrame::new(time);
        match self {
            Self::Pixels(x, y) => frame
                .source(AxisSource::Continuous)
                .value(Axis::Horizontal, x)
                .value(Axis::Vertical, y),
            Self::Lines(x, y) => frame
                .source(AxisSource::Wheel)
                .value(Axis::Horizontal, x * 15.)
                .value(Axis::Vertical, y * 15.)
                .v120(Axis::Horizontal, (x * 120.).round() as i32)
                .v120(Axis::Vertical, (y * 120.).round() as i32),
        }
    }
}

fn serve(
    listener: ListeningSocket,
    receiver: channel::Channel<Command>,
    started: std::sync::mpsc::SyncSender<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    let display = WaylandDisplay::new()?;
    let mut handle = display.handle();
    let mut seats = SeatState::new();
    let mut seat = seats.new_wl_seat(&handle, "tern-preview");
    let pointer = seat.add_pointer();
    let keyboard = seat.add_keyboard(
        XkbConfig {
            layout: "us",
            ..Default::default()
        },
        0,
        0,
    )?;
    let output = Output::new(
        "Preview".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "tern".into(),
            model: "Preview".into(),
        },
    );
    let mode = Mode {
        size: (4096, 4096).into(),
        refresh: 60_000,
    };
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(Scale::Integer(1)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    output.create_global::<Compositor>(&handle);
    let compositor = Compositor {
        output,
        compositor: CompositorState::new::<Compositor>(&handle),
        shell: XdgShellState::new::<Compositor>(&handle),
        shm: ShmState::new::<Compositor>(&handle, vec![]),
        data_device: DataDeviceState::new::<Compositor>(&handle),
        seats,
        pointer,
        keyboard,
        toplevel: None,
        callbacks: Vec::new(),
        start: Instant::now(),
        size: None,
        focused: false,
        pointer_position: (0., 0.),
        pressed_buttons: HashSet::new(),
    };

    let mut event_loop: EventLoop<(WaylandDisplay<Compositor>, Compositor)> = EventLoop::try_new()?;
    let signal = event_loop.get_signal();
    let dispatch_fd = display.as_fd().try_clone_to_owned()?;
    let events = event_loop.handle();
    events.insert_source(
        Generic::new(listener, Interest::READ, PollMode::Level),
        move |_, listener, _| {
            let Some(stream) = listener.accept()? else {
                return Ok(PostAction::Continue);
            };
            handle.insert_client(stream, std::sync::Arc::new(PreviewClient::default()))?;
            Ok(PostAction::Remove)
        },
    )?;
    events.insert_source(
        Generic::new(dispatch_fd, Interest::READ, PollMode::Level),
        |_, _, (display, state)| {
            display.dispatch_clients(state)?;
            Ok(PostAction::Continue)
        },
    )?;
    events.insert_source(receiver, move |event, _, (_, state)| match event {
        Event::Msg(command) => state.command(command),
        Event::Closed => signal.stop(),
    })?;
    events.insert_source(Timer::from_duration(FRAME_INTERVAL), |_, _, (_, state)| {
        let time = state.time();
        for callback in state.callbacks.drain(..) {
            callback.done(time);
        }
        TimeoutAction::ToDuration(FRAME_INTERVAL)
    })?;
    started.send(())?;
    event_loop.run(None, &mut (display, compositor), |(display, _)| {
        let _ = display.flush_clients();
    })?;
    Ok(())
}

struct Compositor {
    output: Output,
    compositor: CompositorState,
    shell: XdgShellState,
    shm: ShmState,
    data_device: DataDeviceState,
    seats: SeatState<Self>,
    keyboard: KeyboardHandle<Self>,
    pointer: PointerHandle<Self>,
    toplevel: Option<ToplevelSurface>,
    callbacks: Vec<wl_callback::WlCallback>,
    start: Instant,
    size: Option<(i32, i32)>,
    focused: bool,
    pointer_position: (f64, f64),
    pressed_buttons: HashSet<u32>,
}

impl Compositor {
    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn configure(&self, surface: &ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.size = self.size.map(Into::into);
            state.states.set(xdg_toplevel::State::Activated);
        });
        surface.send_pending_configure();
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Resize(width, height) => {
                self.size = Some((width, height));
                if let Some(toplevel) = &self.toplevel {
                    self.configure(toplevel);
                }
            }
            Command::Focus(focused) => self.focus(focused),
            Command::Modifiers(modifiers) => self.modifiers(modifiers),
            Command::Key(code, state, modifiers) if self.focused => {
                self.modifiers(modifiers);
                self.key(code, state);
            }
            Command::Key(..) => {}
            Command::Pointer {
                point,
                inside,
                modifiers,
                button,
                scroll,
            } => {
                if self.focused {
                    self.modifiers(modifiers);
                }
                let pointer = self.pointer.clone();
                let time = self.time();
                self.pointer_position = point;
                let surface = self
                    .toplevel
                    .as_ref()
                    .filter(|_| inside)
                    .map(|toplevel| (toplevel.wl_surface().clone(), (0., 0.).into()));
                pointer.motion(
                    self,
                    surface,
                    &MotionEvent {
                        location: point.into(),
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
                if let Some((button, state)) = button {
                    match state {
                        ButtonState::Pressed => self.pressed_buttons.insert(button),
                        ButtonState::Released => self.pressed_buttons.remove(&button),
                    };
                    pointer.button(
                        self,
                        &ButtonEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                            button,
                            state,
                        },
                    );
                }
                pointer.frame(self);
                if let Some(scroll) = scroll {
                    pointer.axis(self, scroll.axis_frame(time));
                    pointer.frame(self);
                }
            }
        }
    }

    fn focus(&mut self, focused: bool) {
        if self.focused == focused {
            return;
        }
        self.focused = focused;
        let keyboard = self.keyboard.clone();
        if !focused {
            for code in keyboard.pressed_keys() {
                self.key(code.raw(), KeyState::Released);
            }
            let pointer = self.pointer.clone();
            let time = self.time();
            for button in std::mem::take(&mut self.pressed_buttons) {
                pointer.button(
                    self,
                    &ButtonEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                        button,
                        state: ButtonState::Released,
                    },
                );
            }
            pointer.motion(
                self,
                None,
                &MotionEvent {
                    location: self.pointer_position.into(),
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
            pointer.frame(self);
        }
        self.apply_focus();
    }

    fn apply_focus(&mut self) {
        let keyboard = self.keyboard.clone();
        let surface = self
            .toplevel
            .as_ref()
            .filter(|_| self.focused)
            .map(|toplevel| toplevel.wl_surface().clone());
        keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
    }

    fn key(&mut self, code: u32, state: KeyState) {
        let keyboard = self.keyboard.clone();
        let time = self.time();
        keyboard.input::<(), _>(
            self,
            code.into(),
            state,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, _, _| FilterResult::Forward,
        );
    }

    fn modifiers(&mut self, modifiers: gpui_kit::Modifiers) {
        let pressed = self.keyboard.pressed_keys();
        // XKB's evdev key codes include an offset of eight.
        for (code, down) in [
            (50, modifiers.shift),
            (37, modifiers.control),
            (64, modifiers.alt),
            (133, modifiers.platform),
        ] {
            if pressed.contains(&code.into()) != down {
                self.key(
                    code,
                    if down {
                        KeyState::Pressed
                    } else {
                        KeyState::Released
                    },
                );
            }
        }
    }
}

#[derive(Default)]
struct PreviewClient(CompositorClientState);
impl ClientData for PreviewClient {}

impl BufferHandler for Compositor {
    fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
}

impl CompositorHandler for Compositor {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        #[expect(
            clippy::expect_used,
            reason = "the private display only inserts clients with PreviewClient data"
        )]
        &client
            .get_data::<PreviewClient>()
            .expect("private GTK client")
            .0
    }

    fn commit(&mut self, surface: &WlSurface) {
        compositor::with_states(surface, |states| {
            let mut cache = states.cached_state.get::<SurfaceAttributes>();
            let attrs = cache.current();
            if let Some(BufferAssignment::NewBuffer(buffer)) = attrs.buffer.take() {
                self.output.enter(surface);
                // GPUI paints GTK's widget snapshot, so the compositor
                // never needs to map or retain the surface buffer.
                buffer.release();
            }
            attrs.damage.clear();
            self.callbacks.append(&mut attrs.frame_callbacks);
        });
    }
}

impl XdgShellHandler for Compositor {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        if self.toplevel.is_some() {
            surface.send_close();
            return;
        }
        self.configure(&surface);
        self.toplevel = Some(surface);
        self.apply_focus();
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if self.toplevel.as_ref() == Some(&surface) {
            self.toplevel = None;
            self.apply_focus();
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _: PositionerState) {
        surface.send_popup_done();
    }

    fn grab(&mut self, _: PopupSurface, _: wl_seat::WlSeat, _: Serial) {}
    fn reposition_request(&mut self, _: PopupSurface, _: PositionerState, _: u32) {}
}

impl ShmHandler for Compositor {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl SeatHandler for Compositor {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }

    fn focus_changed(&mut self, _: &Seat<Self>, _: Option<&WlSurface>) {}
    fn cursor_image(&mut self, _: &Seat<Self>, _: CursorImageStatus) {}
}

impl SelectionHandler for Compositor {
    type SelectionUserData = ();
}

impl DataDeviceHandler for Compositor {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device
    }
}

impl ClientDndGrabHandler for Compositor {}
impl ServerDndGrabHandler for Compositor {
    fn send(&mut self, _: String, _: OwnedFd, _: Seat<Self>) {}
}

impl OutputHandler for Compositor {}

delegate_compositor!(Compositor);
delegate_data_device!(Compositor);
delegate_output!(Compositor);
delegate_seat!(Compositor);
delegate_shm!(Compositor);
delegate_xdg_shell!(Compositor);
