use roxmltree::{Document, ParsingOptions};
use std::{ptr, str};
use windows::{
    Win32::{
        Graphics::{Direct2D::*, Imaging::*},
        System::Com::*,
        UI::Shell::{IStream_Read, IStream_Reset, IStream_Size, SHCreateMemStream},
    },
    core::Interface,
};

const SIDE: u32 = 140; // 最大头像 56 DIP × 250%

fn viewport(svg: &[u8]) -> Option<f32> {
    const NS: &str = "http://www.w3.org/2000/svg";
    let resources = ["linearGradient", "radialGradient", "clipPath", "mask"];
    if svg.len() > 64 * 1024 {
        return None;
    }
    // roxmltree 默认拒绝 DTD。只让静态几何进入 Direct2D，不接受样式表、脚本、图像或 use。
    let options = ParsingOptions {
        nodes_limit: 512,
        ..Default::default()
    };
    let doc = Document::parse_with_options(str::from_utf8(svg).ok()?, options).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name((NS, "svg")) || doc.descendants().any(|n| n.is_pi()) {
        return None;
    }
    for node in root.descendants().filter(|n| n.is_element()) {
        let tag = node.tag_name();
        let allowed = match tag.name() {
            "svg" => node == root,
            "g" | "title" | "defs" | "stop" => true,
            "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => true,
            name => resources.contains(&name),
        };
        if !allowed || tag.namespace() != Some(NS) || node.ancestors().count() > 20 {
            return None;
        }
        for attr in node.attributes() {
            let value = attr.value();
            if attr.namespace().is_some()
                || attr.name().starts_with("on")
                || matches!(attr.name(), "href" | "src" | "filter" | "stroke-dasharray")
                || value.contains(['\\', '/', '@'])
            {
                return None;
            }
            // 只允许图内片段，定义内部不再引用其他节点，避免循环或重复展开。
            if value.contains('(') && value.to_ascii_lowercase().contains("url") {
                let id = value.strip_prefix("url(#")?.strip_suffix(')')?;
                let nested = node
                    .ancestors()
                    .any(|n| resources.contains(&n.tag_name().name()));
                if nested || id.is_empty() || id.contains(['(', ')', ':']) {
                    return None;
                }
            }
        }
    }
    match (root.attribute("width"), root.attribute("height")) {
        (None, None) => Some(SIDE as f32),
        (Some(w), Some(h)) if w == h => w.parse().ok().filter(|n| (1.0..=4096.).contains(n)),
        _ => None,
    }
}

pub(crate) fn png(svg: &[u8]) -> Option<Vec<u8>> {
    // 用逻辑视口适配原图，实际位图始终只分配 SIDE × SIDE。
    let dpi = 96. * SIDE as f32 / viewport(svg)?;
    // SAFETY: 调用线程已初始化 COM。输入输出均为内存流，接口只在当前调用存活，读回长度经检查。
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let format = &GUID_WICPixelFormat32bppPBGRA;
        let bitmap = wic
            .CreateBitmap(SIDE, SIDE, format, WICBitmapCacheOnLoad)
            .ok()?;
        let factory: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
        let target = factory
            .CreateWicBitmapRenderTarget(&bitmap, &Default::default())
            .ok()?;
        let ctx: ID2D1DeviceContext5 = target.cast().ok()?;
        ctx.SetDpi(dpi, dpi);
        let source = SHCreateMemStream(Some(svg))?;
        let document = ctx.CreateSvgDocument(&source, ctx.GetSize()).ok()?;
        ctx.BeginDraw();
        ctx.Clear(None);
        // shortcut: Direct2D 忽略 mask，头像依赖蒙版呈现主体时再换支持蒙版的渲染器。
        ctx.DrawSvgDocument(&document);
        ctx.EndDraw(None, None).ok()?;

        let stream = SHCreateMemStream(None)?;
        let encoder = wic
            .CreateEncoder(&GUID_ContainerFormatPng, ptr::null())
            .ok()?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, ptr::null_mut()).ok()?;
        let frame = frame?;
        frame.Initialize(None).ok()?;
        frame.WriteSource(&bitmap, ptr::null()).ok()?;
        frame.Commit().ok()?;
        encoder.Commit().ok()?;
        let len = IStream_Size(&stream).ok()?;
        if !(1..=128 * 1024).contains(&len) {
            return None;
        }
        IStream_Reset(&stream).ok()?;
        let mut png = vec![0; len as usize];
        IStream_Read(&stream, png.as_mut_ptr().cast(), len as u32).ok()?;
        Some(png)
    }
}

#[test]
fn static_avatar() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8">
        <defs><clipPath id="half"><rect width="4" height="8"/></clipPath></defs>
        <rect width="8" height="8" fill="red" clip-path="url(#half)"/></svg>"#;
    // SAFETY: 测试线程模拟工作线程的 STA，所有接口均在反初始化前释放。
    let bytes = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let result = png(svg);
        CoUninitialize();
        result.unwrap()
    };
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(&bytes[16..24], &[0, 0, 0, 140, 0, 0, 0, 140]);
}

#[test]
fn rejects_unsafe_or_oversized_svg() {
    let wrap = |body: &str| format!(r#"<svg xmlns="http://www.w3.org/2000/svg">{body}</svg>"#);
    for body in [
        "<g>",
        "<script/>",
        "<use/>",
        "<image href='other.png'/>",
        "<path fill='url(other.svg#p)'/>",
        "<clipPath id='a' clip-path='url(#a)'/>",
    ] {
        assert!(viewport(wrap(body).as_bytes()).is_none());
    }
    assert!(viewport(format!("<!DOCTYPE svg>{}", wrap("")).as_bytes()).is_none());
    assert!(viewport(wrap(&" ".repeat(64 * 1024)).as_bytes()).is_none());
}
