use std::{ffi::CStr, marker::PhantomData, rc::Rc};
use windows::{
    Foundation::TimeSpan,
    System::Power::{
        BatteryStatus, EnergySaverStatus, IPowerManagerStatics, PowerManager, PowerSupplyStatus,
    },
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::{
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            WinRT::{
                RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RO_INIT_TYPE, RoInitialize,
                RoUninitialize,
            },
        },
    },
    core::{Interface, Result, factory},
};

// A successful RoInitialize (including S_FALSE) must be balanced on this thread.
pub(crate) struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    pub fn enter(kind: RO_INIT_TYPE) -> Result<Self> {
        // SAFETY: The !Send guard owns this thread's matching RoUninitialize.
        unsafe { RoInitialize(kind)? };
        Ok(Self(PhantomData))
    }

    pub fn caller() -> Result<Self> {
        match Self::enter(RO_INIT_MULTITHREADED) {
            Err(e) if e.code() == RPC_E_CHANGED_MODE => Self::enter(RO_INIT_SINGLETHREADED),
            result => result,
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: The initializing thread owns this guard and has released its COM objects.
        unsafe { RoUninitialize() };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Battery {
    NotPresent,
    Discharging,
    Idle,
    Charging,
}

impl Battery {
    pub fn name(self) -> &'static CStr {
        match self {
            Self::NotPresent => c"not_present",
            Self::Discharging => c"discharging",
            Self::Idle => c"idle",
            Self::Charging => c"charging",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub battery: Battery,
    pub plugged: bool,
    pub percent: Option<u8>,
    pub saver: bool,
    pub remaining_seconds: Option<u32>,
}

#[derive(Default)]
struct Readings {
    system: SYSTEM_POWER_STATUS,
    battery: BatteryStatus,
    supply: PowerSupplyStatus,
    saver: EnergySaverStatus,
    percent: i32,
    remaining: TimeSpan,
}

impl Readings {
    fn battery(&self) -> Battery {
        match self.battery {
            // Win32 uses an all-bits-set sentinel when the battery flag is unknown.
            _ if self.system.BatteryFlag != u8::MAX && self.system.BatteryFlag & 128 != 0 => {
                Battery::NotPresent
            }
            BatteryStatus::NotPresent => Battery::NotPresent,
            BatteryStatus::Discharging => Battery::Discharging,
            BatteryStatus::Charging => Battery::Charging,
            _ => Battery::Idle,
        }
    }

    fn plugged(&self) -> bool {
        self.supply != PowerSupplyStatus::NotPresent || self.system.ACLineStatus == 1
    }

    fn on_battery_power(&self) -> bool {
        self.battery() == Battery::Discharging && !self.plugged()
    }

    fn percent(&self) -> Option<u8> {
        if self.battery() == Battery::NotPresent {
            return None;
        }
        [self.percent, i32::from(self.system.BatteryLifePercent)]
            .into_iter()
            .find(|n| (0..=100).contains(n))
            .map(|n| n as u8)
    }

    fn remaining_seconds(&self) -> Option<u32> {
        const TICKS_PER_SECOND: i64 = 10_000_000;
        const MAX_SECONDS: u32 = 604_800;
        if !self.on_battery_power() {
            return None;
        }
        let ticks = self.remaining.Duration;
        if (TICKS_PER_SECOND..=i64::from(MAX_SECONDS) * TICKS_PER_SECOND).contains(&ticks) {
            Some((ticks / TICKS_PER_SECOND) as u32)
        } else {
            Some(self.system.BatteryLifeTime).filter(|n| (1..=MAX_SECONDS).contains(n))
        }
    }

    fn normalize(&self) -> Snapshot {
        Snapshot {
            battery: self.battery(),
            plugged: self.plugged(),
            percent: self.percent(),
            saver: self.saver == EnergySaverStatus::On || self.system.SystemStatusFlag == 1,
            remaining_seconds: self.remaining_seconds(),
        }
    }
}

// Own an uncached factory reference. Each VM can close and unload the DLL independently.
pub(crate) struct Manager(pub IPowerManagerStatics);

impl Manager {
    pub fn open() -> Result<Self> {
        factory::<PowerManager, _>().map(Self)
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let api = self.0.vtable();
        let this = self.0.as_raw();
        let mut raw = Readings::default();
        // SAFETY: The apartment owns the factory. Each getter writes its declared output type.
        unsafe {
            GetSystemPowerStatus(&mut raw.system)?;
            (api.BatteryStatus)(this, &mut raw.battery).ok()?;
            (api.PowerSupplyStatus)(this, &mut raw.supply).ok()?;
            (api.EnergySaverStatus)(this, &mut raw.saver).ok()?;
            if raw.battery() != Battery::NotPresent {
                (api.RemainingChargePercent)(this, &mut raw.percent).ok()?;
            }
            if raw.on_battery_power() {
                (api.RemainingDischargeTime)(this, &mut raw.remaining).ok()?;
            }
        }
        Ok(raw.normalize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discharging() -> Readings {
        Readings {
            system: SYSTEM_POWER_STATUS {
                BatteryFlag: 1,
                BatteryLifePercent: 76,
                BatteryLifeTime: 90,
                ..Default::default()
            },
            battery: BatteryStatus::Discharging,
            percent: 75,
            remaining: TimeSpan {
                Duration: 600_000_000,
            },
            ..Default::default()
        }
    }

    #[test]
    fn absent_battery_suppresses_stale_charge_and_estimates_from_both_sources() {
        for (battery, flag) in [
            (BatteryStatus::Charging, 128),
            (BatteryStatus::Discharging, 128 | 1),
            (BatteryStatus::NotPresent, 1),
            (BatteryStatus::NotPresent, u8::MAX),
        ] {
            let mut raw = discharging();
            raw.battery = battery;
            raw.system.BatteryFlag = flag;
            let s = raw.normalize();
            assert_eq!(
                (s.battery, s.percent, s.remaining_seconds),
                (Battery::NotPresent, None, None)
            );
        }
    }

    #[test]
    fn unknown_win32_battery_flag_preserves_winrt_discharge_readings() {
        let mut raw = discharging();
        raw.system.BatteryFlag = u8::MAX;
        let s = raw.normalize();
        assert_eq!(
            (s.battery, s.percent, s.remaining_seconds),
            (Battery::Discharging, Some(75), Some(60))
        );
    }

    #[test]
    fn percentage_and_discharge_time_accept_only_usable_measurements() {
        let mut raw = discharging();
        for (winrt, win32, expected) in [
            (75, 76, Some(75)),
            (0, 255, Some(0)),
            (100, 255, Some(100)),
            (-1, 31, Some(31)),
            (101, 101, None),
            (255, 255, None),
        ] {
            raw.percent = winrt;
            raw.system.BatteryLifePercent = win32;
            assert_eq!(raw.normalize().percent, expected);
        }
        for (ticks, seconds, expected) in [
            (10_000_000, u32::MAX, Some(1)),
            (609_999_999, 90, Some(60)),
            (6_048_000_000_000, 0, Some(604_800)),
            (6_048_000_000_001, 604_801, None),
            (9_999_999, 0, None),
            (i64::MAX, u32::MAX, None),
            (0, 604_800, Some(604_800)),
            (-1, 1, Some(1)),
            (i64::MIN, u32::MAX, None),
        ] {
            raw.remaining.Duration = ticks;
            raw.system.BatteryLifeTime = seconds;
            assert_eq!(raw.normalize().remaining_seconds, expected);
        }
    }

    #[test]
    fn ac_and_saver_combine_sources_and_only_unplugged_discharge_has_an_estimate() {
        let mut raw = discharging();
        for (supply, line) in [
            (PowerSupplyStatus::Inadequate, 0),
            (PowerSupplyStatus::NotPresent, 1),
        ] {
            raw.supply = supply;
            raw.system.ACLineStatus = line;
            let s = raw.normalize();
            assert!(s.plugged);
            assert_eq!(
                (s.battery, s.remaining_seconds),
                (Battery::Discharging, None)
            );
        }
        raw.system.ACLineStatus = 255;
        for (status, battery) in [
            (BatteryStatus::Idle, Battery::Idle),
            (BatteryStatus::Charging, Battery::Charging),
        ] {
            raw.battery = status;
            let s = raw.normalize();
            assert!(!s.plugged);
            assert_eq!((s.battery, s.remaining_seconds), (battery, None));
        }
        for (saver, flag, on) in [
            (EnergySaverStatus::On, 0, true),
            (EnergySaverStatus::Off, 1, true),
            (EnergySaverStatus::Disabled, 2, false),
        ] {
            raw.saver = saver;
            raw.system.SystemStatusFlag = flag;
            assert_eq!(raw.normalize().saver, on);
        }
    }
}
