//! 由插件消息泵读取一次 Windows 定位，不向系统注册可能晚于 DLL 卸载的回调。

#[allow(dead_code, reason = "复用 Lua 5.1 绑定和宿主 ABI 校验")]
#[path = "../../island-http/src/lua.rs"]
mod lua;

use lua::{Function, Lua};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
    time::Duration,
};
use windows::{
    Devices::Geolocation::{Geolocator, Geoposition, PositionAccuracy, PositionSource},
    Security::Authorization::AppCapabilityAccess::{
        AppCapability, AppCapabilityAccessStatus, IAppCapabilityStatics,
    },
    Win32::Foundation::{E_ACCESSDENIED, E_FAIL},
    core::{Error, Interface, Result, Type, factory, h, imp::IGenericFactory},
};
use windows_future::{AsyncStatus, IAsyncOperation};

struct Request {
    operation: IAsyncOperation<Geoposition>,
    _locator: Geolocator,
}

// 偏好窗口在另一进程；插件线程不能代替前台 UI 调 RequestAccessAsync。
// 只检查 Windows 已授予的权限，需要用户决定时由偏好页引导至系统设置。
fn access() -> Result<AppCapabilityAccessStatus> {
    let class = factory::<AppCapability, IAppCapabilityStatics>()?;
    let mut raw = ptr::null_mut();
    // SAFETY: 固定 HSTRING 在调用期间有效，局部工厂返回一个 AppCapability 强引用。
    let capability: AppCapability = unsafe {
        (class.vtable().Create)(
            class.as_raw(),
            std::mem::transmute_copy(h!("location")),
            &mut raw,
        )
        .ok()?;
        Type::from_abi(raw)?
    };
    capability.CheckAccess()
}

// 仅接受系统明确标出的设备定位源；精确坐标不离开原生模块。
fn coarse(source: PositionSource, lat: f64, lon: f64) -> Result<(f64, f64)> {
    if !matches!(
        source,
        PositionSource::Satellite | PositionSource::WiFi | PositionSource::Cellular
    ) || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return Err(E_FAIL.into());
    }
    Ok(((lat * 10.).round() / 10., (lon * 10.).round() / 10.))
}

impl Request {
    fn start(status: AppCapabilityAccessStatus) -> Result<Self> {
        if status != AppCapabilityAccessStatus::Allowed {
            return Err(E_ACCESSDENIED.into());
        }
        // 宿主已在插件线程初始化 MTA。局部工厂不在 DLL 热重载后遗留静态引用。
        let locator: Geolocator = factory::<Geolocator, IGenericFactory>()?.ActivateInstance()?;
        // 允许 Windows 选用 GPS；只取一个点，不订阅移动，也不开启免授权回退。
        locator.SetDesiredAccuracy(PositionAccuracy::High)?;
        // 超时由 WinRT 判定，消息泵晚轮询时仍能读到已完成的结果。
        let operation = locator.GetGeopositionAsyncWithAgeAndTimeout(
            Duration::from_secs(60).into(),
            Duration::from_secs(15).into(),
        )?;
        Ok(Self {
            operation,
            _locator: locator,
        })
    }

    fn poll(&self) -> Result<Option<(f64, f64)>> {
        if self.operation.Status()? == AsyncStatus::Started {
            return Ok(None);
        }
        let coordinate = self.operation.GetResults()?.Coordinate()?;
        let point = coordinate.Point()?.Position()?;
        coarse(
            coordinate.PositionSource()?,
            point.Latitude,
            point.Longitude,
        )
        .map(Some)
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let _ = self.operation.Cancel();
    }
}

type Slot = Option<Request>;
const TYPE: &CStr = c"island.location.request";
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, bytes: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, index: c_int, name: *const c_char) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_pushvalue(l: Lua, index: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_pushnumber(l: Lua, value: f64);
}

fn failure(lua: Lua, error: Error) -> c_int {
    lua.failure(if error.code() == E_ACCESSDENIED {
        "denied"
    } else {
        "unavailable"
    })
}

extern "C-unwind" fn request(lua: Lua) -> c_int {
    // SAFETY: x64 LuaJIT 的完整 userdata 按 8 字节对齐，启动前先装好终结器。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_setmetatable(lua, -2);
        slot
    };
    match access().and_then(Request::start) {
        Ok(job) => {
            // SAFETY: 新建的槽位仍在本调用栈顶，未对外暴露。
            unsafe { slot.write(Some(job)) };
            1
        }
        Err(e) => failure(lua, e),
    }
}

extern "C-unwind" fn cancel(lua: Lua) -> c_int {
    // SAFETY: 仅在所属 VM 取走已校验的槽位；结束、取消及 __gc 可以重复执行。
    unsafe { (*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>()).take() };
    0
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    // SAFETY: 首参持有本模块的请求，仅在插件线程借用，调用 Lua 前结束借用。
    let slot = unsafe { &mut *luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>() };
    let Some(job) = slot else {
        return lua.failure("closed");
    };
    let Some(result) = job.poll().transpose() else {
        return 0;
    };
    slot.take();
    match result {
        Ok((lat, lon)) => {
            lua.table(2);
            // SAFETY: 两个数值依次压在结果表上方，写入字段后弹出。
            unsafe {
                lua_pushnumber(lua, lat);
                lua.set(c"latitude");
                lua_pushnumber(lua, lon);
                lua.set(c"longitude");
            }
            1
        }
        Err(e) => failure(lua, e),
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_location(lua: Lua) -> c_int {
    lua.module(&[(c"poll", poll), (c"cancel", cancel)]);
    // SAFETY: 元表仅供本模块使用，__index 引用上述方法表。
    unsafe {
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_pushvalue(lua, -2);
        lua.set(c"__index");
        lua_pushcclosure(lua, cancel, 0);
        lua.set(c"__gc");
        lua_pushboolean(lua, 0);
        lua.set(c"__metatable");
    }
    lua.module(&[(c"request", request)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_grants_can_reach_the_locator() {
        for access in [
            AppCapabilityAccessStatus::DeniedByUser,
            AppCapabilityAccessStatus::DeniedBySystem,
            AppCapabilityAccessStatus::NotDeclaredByApp,
            AppCapabilityAccessStatus::UserPromptRequired,
        ] {
            assert_eq!(Request::start(access).err().unwrap().code(), E_ACCESSDENIED);
        }
    }

    #[test]
    fn only_valid_device_positions_leave_the_module_and_only_in_tenths() {
        for source in [
            PositionSource::Satellite,
            PositionSource::WiFi,
            PositionSource::Cellular,
        ] {
            assert_eq!(
                coarse(source, 30.29365, -120.16142).unwrap(),
                (30.3, -120.2)
            );
        }
        for source in [
            PositionSource::IPAddress,
            PositionSource::Default,
            PositionSource::Unknown,
            PositionSource::Obfuscated,
        ] {
            assert!(coarse(source, 30., 120.).is_err());
        }
        for (lat, lon) in [
            (f64::NAN, 0.),
            (0., f64::INFINITY),
            (90.01, 0.),
            (0., -180.01),
        ] {
            assert!(coarse(PositionSource::Satellite, lat, lon).is_err());
        }
    }
}
