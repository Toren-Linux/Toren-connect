//! Fingers on a device that is a second screen here. They move a pointer that
//! belongs to that one screen, so they reach nothing on the others.

use anyhow::{Context, Result};
use std::collections::BTreeSet;
use std::sync::mpsc;
use std::time::Instant;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 as Manager, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1 as Pointer};

/// The far end of the screen, for both directions.
const END: u32 = u16::MAX as u32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Touch {
    To(u16, u16),
    /// The left button, or the right one.
    Press { right: bool },
    Release { right: bool },
    /// In tenths of a point. Nothing at all says that the finger left.
    Scroll(i16, i16),
}

impl Touch {
    /// The last byte says what it is. It is never zero, which is how these
    /// differ from the times of pictures.
    pub fn read(b: [u8; 8]) -> Option<Touch> {
        let two = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let right = match b[4] {
            0 => false,
            1 => true,
            _ => return None,
        };
        match b[7] {
            1 => Some(Touch::To(two(0), two(2))),
            2 => Some(Touch::Press { right }),
            3 => Some(Touch::Release { right }),
            4 => Some(Touch::Scroll(two(0) as i16, two(2) as i16)),
            _ => None,
        }
    }
}

/// A thread that does what it is told. It lets go of everything at the end.
pub struct Hand(mpsc::Sender<Touch>);

impl Hand {
    /// On the screen with this name.
    pub fn on(name: &str) -> Hand {
        let (tx, rx) = mpsc::channel();
        let name = name.to_string();
        std::thread::spawn(move || {
            if let Err(e) = work(&name, &rx) {
                eprintln!("touch: {e:#}");
            }
        });
        Hand(tx)
    }

    /// False when it does not work any more.
    pub fn touch(&self, t: Touch) -> bool {
        self.0.send(t).is_ok()
    }
}

#[derive(Default)]
pub(crate) struct Names(Vec<(wl_output::WlOutput, String)>);

impl Names {
    pub(crate) fn find(&mut self, globals: &GlobalList, queue: &mut EventQueue<Names>) -> Result<()> {
        for g in globals.contents().clone_list() {
            if g.interface == "wl_output" && g.version >= 4 {
                globals.registry().bind::<wl_output::WlOutput, _, _>(g.name, 4, &queue.handle(), ());
            }
        }
        queue.roundtrip(self)?;
        Ok(())
    }

    pub(crate) fn get(&self, name: &str) -> Result<wl_output::WlOutput> {
        self.0.iter().find(|(_, n)| n == name).map(|(o, _)| o.clone()).with_context(|| format!("the screen {name} is gone"))
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Names {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_output::WlOutput, ()> for Names {
    fn event(s: &mut Self, o: &wl_output::WlOutput, e: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = e {
            s.0.push((o.clone(), name));
        }
    }
}

delegate_noop!(Names: ignore wl_seat::WlSeat);
delegate_noop!(Names: ignore Manager);
delegate_noop!(Names: ignore Pointer);

fn pointer(name: &str) -> Result<(EventQueue<Names>, Names, Pointer)> {
    let c = Connection::from_socket(crate::whole::there()?)?;
    let (globals, mut queue) = registry_queue_init::<Names>(&c)?;
    let h = queue.handle();
    let manager: Manager = globals.bind(&h, 2..=2, ()).context("this desktop takes no touches from elsewhere")?;
    let seat: wl_seat::WlSeat = globals.bind(&h, 1..=1, ())?;
    let mut names = Names::default();
    names.find(&globals, &mut queue)?;
    let p = manager.create_virtual_pointer_with_output(Some(&seat), Some(&names.get(name)?), &h, ());
    Ok((queue, names, p))
}

fn work(name: &str, todo: &mpsc::Receiver<Touch>) -> Result<()> {
    let (mut queue, mut names, p) = pointer(name)?;
    let start = Instant::now();
    let mut held = BTreeSet::new();
    while let Ok(first) = todo.recv() {
        for t in std::iter::once(first).chain(todo.try_iter()) {
            let now = start.elapsed().as_millis() as u32;
            match t {
                Touch::To(x, y) => p.motion_absolute(now, x.into(), y.into(), END, END),
                Touch::Press { right } if held.insert(right) => p.button(now, button(right), wl_pointer::ButtonState::Pressed),
                Touch::Release { right } if held.remove(&right) => p.button(now, button(right), wl_pointer::ButtonState::Released),
                Touch::Press { .. } | Touch::Release { .. } => continue,
                Touch::Scroll(x, y) => {
                    p.axis_source(wl_pointer::AxisSource::Finger);
                    for (by, axis) in [(x, wl_pointer::Axis::HorizontalScroll), (y, wl_pointer::Axis::VerticalScroll)] {
                        if by != 0 {
                            p.axis(now, axis, f64::from(by) / 10.0);
                        } else if (x, y) == (0, 0) {
                            p.axis_stop(now, axis);
                        }
                    }
                }
            }
            p.frame();
        }
        queue.roundtrip(&mut names)?;
    }
    for right in held {
        p.button(start.elapsed().as_millis() as u32, button(right), wl_pointer::ButtonState::Released);
        p.frame();
    }
    p.destroy();
    queue.roundtrip(&mut names)?;
    Ok(())
}

fn button(right: bool) -> u32 {
    if right { 0x111 } else { 0x110 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_touches_are_read() {
        assert_eq!(Touch::read([1, 2, 3, 4, 0, 0, 0, 1]), Some(Touch::To(0x201, 0x403)));
        assert_eq!(Touch::read([0, 0, 0, 0, 1, 0, 0, 2]), Some(Touch::Press { right: true }));
        assert_eq!(Touch::read([0, 0, 0, 0, 0, 0, 0, 3]), Some(Touch::Release { right: false }));
        assert_eq!(Touch::read([0xff, 0xff, 10, 0, 0, 0, 0, 4]), Some(Touch::Scroll(-1, 10)));
        for bad in [[0; 8], [0, 0, 0, 0, 2, 0, 0, 2], [0, 0, 0, 0, 0, 0, 0, 5], [0xff; 8]] {
            assert_eq!(Touch::read(bad), None, "{bad:?}");
        }
        // the time of a picture ends with a zero for the next two thousand years
        assert_eq!((crate::packet::now().as_micros() as u64).to_le_bytes()[7], 0);
    }

    /// For a desktop: TOUCH_SCREEN=name cargo test a_real_desktop -- --ignored
    #[test]
    #[ignore = "clicks on the screen that TOUCH_SCREEN names"]
    fn a_real_desktop_is_touched() {
        let h = Hand::on(&std::env::var("TOUCH_SCREEN").unwrap());
        let go = |t: Touch| {
            assert!(h.touch(t));
            std::thread::sleep(std::time::Duration::from_millis(60));
        };
        go(Touch::To(0x4000, 0x8000));
        go(Touch::Press { right: false });
        go(Touch::Release { right: false });
        go(Touch::Press { right: true });
        go(Touch::Release { right: true });
        for _ in 0..3 {
            go(Touch::Scroll(0, 200));
        }
        go(Touch::Scroll(0, 0));
        // held when the device goes away
        go(Touch::Press { right: false });
        go(Touch::To(0xc000, 0x8000));
        drop(h);
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}
