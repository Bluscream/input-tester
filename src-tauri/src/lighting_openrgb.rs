//! The worker's [`Connector`] and [`Link`] over the `openrgb2` SDK client. A child module of
//! `lighting`.

use anyhow::{Context, Result, anyhow};
use input_tester_core::device::usb_ids;
use openrgb2::{Color, ColorMode, Controller, DeviceType, ModeData, ModeFlag, OpenRgbClient};

use super::stash::Known;
use super::{Connector, DeviceIdent, DeviceState, Link, ModeInfo, Names, Target, Unreachable};

const CLIENT_NAME: &str = "input-tester";
/// Highest SDK protocol `openrgb2` 0.4 speaks. (Requesting 5 does not work: its handshake
/// always negotiates with 6 and then misreads the replies.)
///
/// Known `openrgb2` weakness: on 6 every LED update waits for an acknowledgement under a 1 s
/// timeout, and a timeout firing mid-packet leaves the stream desynchronised
/// (`expected OpenRGB magic value`). The worker therefore never reuses a connection after an
/// error and reconnects with backoff.
const PROTOCOL_VERSION: u32 = 6;

/// Connects through the `OpenRGB` SDK.
pub(super) struct Sdk;

/// One controller and the client it talks through.
pub(super) struct SdkLink {
    // Kept alive: the controller talks through the client's protocol handle.
    _client: OpenRgbClient,
    controller: Controller,
    known: Known,
    by_index: bool,
}

impl From<&ModeData> for ModeInfo {
    fn from(m: &ModeData) -> Self {
        let flags = m.flags();
        Self {
            name: m.name().to_owned(),
            per_led: m.color_mode() == ColorMode::PerLED,
            auto_save: flags.contains(ModeFlag::AutomaticSave),
            animated: flags.contains(ModeFlag::HasSpeed)
                || flags.contains(ModeFlag::HasDirectionLR)
                || flags.contains(ModeFlag::HasDirectionUD)
                || flags.contains(ModeFlag::HasDirectionHV),
        }
    }
}

fn ident_of(c: &Controller) -> DeviceIdent {
    DeviceIdent {
        name: c.name().to_owned(),
        location: c.location().to_owned(),
        serial: c.serial().to_owned(),
    }
}

impl Link for SdkLink {
    fn name(&self) -> String {
        self.controller.name().to_owned()
    }

    fn known(&self) -> &Known {
        &self.known
    }

    fn answered_as(&self) -> DeviceIdent {
        ident_of(&self.controller)
    }

    fn is_by_index(&self) -> bool {
        self.by_index
    }

    fn led_names(&self) -> Vec<String> {
        self.controller
            .led_iter()
            .map(|l| l.name().to_owned())
            .collect()
    }

    async fn read_state(&mut self) -> Result<DeviceState> {
        self.controller
            .sync_controller_data()
            .await
            .context("reading device state")?;
        let modes: Vec<ModeInfo> = self.controller.modes().iter().map(ModeInfo::from).collect();
        // `active_mode()` panics (inside openrgb2) for a device without modes.
        let active = if modes.is_empty() {
            String::new()
        } else {
            self.controller.active_mode().name().to_owned()
        };
        Ok(DeviceState {
            modes,
            active,
            colors: self.controller.colors().to_vec(),
        })
    }

    async fn set_mode(&mut self, mode: &str, max_brightness: bool) -> Result<()> {
        let found = self
            .controller
            .mode_iter()
            .find(|m| m.name() == mode)
            .ok_or_else(|| anyhow!("{} has no mode {mode:?}", self.controller.name()))?;
        let mut builder = found.builder();
        // Full brightness where the mode has a brightness setting (as openrgb2's own switch
        // to direct mode does).
        if max_brightness && let Err(e) = builder.set_max_brightness() {
            tracing::debug!("mode {mode:?} has no brightness setting: {e}");
        }
        builder
            .execute(&self.controller)
            .await
            .with_context(|| format!("switching to mode {mode:?}"))
    }

    async fn set_leds(&mut self, colors: Vec<Color>) -> Result<()> {
        self.controller
            .set_leds(colors)
            .await
            .context("setting LED colours")
    }
}

impl Connector for Sdk {
    type Link = SdkLink;

    async fn connect(&self, target: &Target, exact: Option<&Known>) -> Result<(SdkLink, Names)> {
        let (host, port, device) = target;
        let (host, port, device) = (host.as_str(), *port, device.as_deref());
        let mut client = match OpenRgbClient::connect_to((host, port), PROTOCOL_VERSION).await {
            Ok(c) => c,
            // The TCP connection itself failed: nothing listens there.
            Err(e @ openrgb2::OpenRgbError::ConnectionError { .. }) => {
                return Err(
                    Unreachable(format!("connecting to OpenRGB at {host}:{port}: {e}")).into(),
                );
            }
            Err(e) => {
                return Err(e).with_context(|| format!("connecting to OpenRGB at {host}:{port}"));
            }
        };
        client
            .set_name(CLIENT_NAME)
            .await
            .context("setting client name")?;
        // From 6 on, controllers have ids of their own.
        let by_index = client.get_protocol_version() < 6;
        let controllers = client
            .get_all_controllers()
            .await
            .context("listing devices")?;
        // First name per id wins: one USB device can appear as several OpenRGB devices. On
        // Linux the location is a hidraw node, whose ids are read from sysfs (only for a local
        // server: the node names a device on the machine OpenRGB runs on).
        let local = crate::hidraw::is_local_host(host);
        let mut names: Names = Vec::new();
        for c in controllers.iter() {
            let ids = match usb_ids(c.location()) {
                (Some(vid), Some(pid)) => Some((vid, pid)),
                _ if local => crate::hidraw::usb_ids(c.location()),
                _ => None,
            };
            if let Some((vid, pid)) = ids
                && !names.iter().any(|(v, p, _)| (*v, *p) == (vid, pid))
            {
                names.push((vid, pid, c.name().to_owned()));
            }
        }
        let idents: Vec<DeviceIdent> = controllers.iter().map(ident_of).collect();
        let index = match (exact, device) {
            // The stashed controller, also after a re-plug moved it to another location.
            (Some(want), _) => want.find(&idents).ok_or_else(|| {
                anyhow!(
                    "The OpenRGB device {:?} at {:?} is gone, or cannot be told from its twin.",
                    want.ident.name,
                    want.ident.location
                )
            })?,
            (None, Some(name)) => controllers
                .iter()
                .position(|c| c.name() == name)
                .ok_or_else(|| anyhow!("No OpenRGB device named {name:?}."))?,
            (None, None) => controllers
                .iter()
                .position(|c| c.device_type() == DeviceType::Keyboard)
                .ok_or_else(|| anyhow!("OpenRGB reports no keyboard."))?,
        };
        let known = Known::at(&idents, index).ok_or_else(|| anyhow!("the device list changed"))?;
        let controller = controllers
            .into_iter()
            .nth(index)
            .ok_or_else(|| anyhow!("the device list changed"))?;
        tracing::info!(
            device = controller.name(),
            leds = controller.num_leds(),
            "openrgb connected"
        );
        Ok((
            SdkLink {
                _client: client,
                controller,
                known,
                by_index,
            },
            names,
        ))
    }
}
