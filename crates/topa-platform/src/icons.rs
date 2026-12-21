//! OS 가 파일·폴더에 쓰는 기본 아이콘을 PNG 로 꺼낸다.
//!
//! macOS 는 파인더가 쓰는 아이콘(다운로드·문서 같은 특수 폴더 그림 포함)을 그대로 가져온다.
//! Windows 는 셸 아이콘 API(`SHGetFileInfoW`)로 확장자별 아이콘을 가져온다.
//! 그 밖의 OS 는 아직 구현이 없어 `None` 을 돌려주고, 화면은 대체 그림을 쓴다.

use std::path::Path;

/// `path` 가 가리키는 파일·폴더의 시스템 아이콘 PNG. 얻지 못하면 `None`.
pub fn file_icon_png(path: &Path) -> Option<Vec<u8>> {
    imp::file_icon_png(path)
}

/// 파일 형식의 시스템 아이콘 PNG. `file_type` 은 확장자(`txt`, 점 없이)나 형식 식별자
/// (`public.folder` 같은 UTI) 다. 파일이 실제로 없어도 형식만으로 그린다.
pub fn type_icon_png(file_type: &str) -> Option<Vec<u8>> {
    imp::type_icon_png(file_type)
}

/// 네트워크(서버) 를 나타내는 시스템 아이콘 PNG.
pub fn network_icon_png() -> Option<Vec<u8>> {
    imp::network_icon_png()
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::Path;

    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSImageNameNetwork, NSWorkspace,
    };
    use objc2_foundation::{NSDictionary, NSSize, NSString};

    /// 화면에서 2배로 보이는 크기까지 충분하도록 이 크기로 그려서 PNG 로 만든다.
    const RENDER: f64 = 64.0;

    pub fn file_icon_png(path: &Path) -> Option<Vec<u8>> {
        let path = NSString::from_str(path.to_str()?);
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
        png(&icon)
    }

    #[allow(deprecated)] // 확장자 문자열로 바로 묻는 API 는 이것뿐이다.
    pub fn type_icon_png(file_type: &str) -> Option<Vec<u8>> {
        let ty = NSString::from_str(file_type);
        png(&NSWorkspace::sharedWorkspace().iconForFileType(&ty))
    }

    pub fn network_icon_png() -> Option<Vec<u8>> {
        let icon = NSImage::imageNamed(unsafe { NSImageNameNetwork })?;
        png(&icon)
    }

    fn png(image: &Retained<NSImage>) -> Option<Vec<u8>> {
        image.setSize(NSSize::new(RENDER, RENDER));
        let tiff = image.TIFFRepresentation()?;
        let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
        let data = unsafe {
            rep.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        }?;
        Some(data.to_vec())
    }
}

/// 아이콘 비트맵(BGRA)을 RGBA 로 바꾼다. 알파가 전부 0 이면(옛 아이콘) `mask`(0 이 아니면 투명)로 알파를 채운다.
#[cfg_attr(not(windows), allow(dead_code))]
fn bgra_to_rgba(bgra: &[u8], mask: Option<&[u8]>) -> Vec<u8> {
    let has_alpha = bgra.chunks_exact(4).any(|p| p[3] != 0);
    let mut out = Vec::with_capacity(bgra.len());
    for (i, p) in bgra.chunks_exact(4).enumerate() {
        let alpha = if has_alpha {
            p[3]
        } else if mask.is_some_and(|m| m.get(i * 4).is_some_and(|&b| b != 0)) {
            0
        } else {
            255
        };
        out.extend_from_slice(&[p[2], p[1], p[0], alpha]);
    }
    out
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP, ReleaseDC,
    };
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::Shell::{
        SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGSI_ICON, SHGSI_LARGEICON, SHGetFileInfoW, SHGetStockIconInfo,
        SHFILEINFOW, SHSTOCKICONINFO, SIID_SERVER,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
    use windows::core::PCWSTR;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// 셸 확장이 만드는 아이콘을 위해 스레드마다 한 번 COM 을 켠다(이미 켜져 있어도 무방하다).
    fn com() {
        thread_local! { static DONE: () = unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }; }
        DONE.with(|_| {});
    }

    fn pixels(bitmap: HBITMAP, w: i32, h: i32) -> Option<Vec<u8>> {
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // 위에서 아래로
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let hdc = unsafe { GetDC(Some(HWND::default())) };
        let rows = unsafe { GetDIBits(hdc, bitmap, 0, h as u32, Some(buf.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS) };
        unsafe { ReleaseDC(Some(HWND::default()), hdc) };
        (rows != 0).then_some(buf)
    }

    /// 아이콘을 PNG 로 만들고 아이콘 자원을 돌려준다.
    fn icon_png(icon: HICON) -> Option<Vec<u8>> {
        let mut info = ICONINFO::default();
        unsafe { GetIconInfo(icon, &mut info) }.ok()?;
        let result = (|| {
            let mut bm = BITMAP::default();
            let got = unsafe { GetObjectW(info.hbmColor.into(), std::mem::size_of::<BITMAP>() as i32, Some((&mut bm as *mut BITMAP).cast())) };
            if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
                return None;
            }
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            let color = pixels(info.hbmColor, w, h)?;
            let mask = pixels(info.hbmMask, w, h);
            let rgba = super::bgra_to_rgba(&color, mask.as_deref());
            let mut png = Vec::new();
            let mut enc = png::Encoder::new(&mut png, w as u32, h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().ok()?.write_image_data(&rgba).ok()?;
            Some(png)
        })();
        unsafe {
            let _ = DeleteObject(info.hbmColor.into());
            let _ = DeleteObject(info.hbmMask.into());
            let _ = DestroyIcon(icon);
        }
        result
    }

    fn shell_icon(path: &str, attrs: FILE_FLAGS_AND_ATTRIBUTES, by_attrs_only: bool) -> Option<Vec<u8>> {
        com();
        let path = wide(path);
        let mut info = SHFILEINFOW::default();
        let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
        if by_attrs_only {
            flags |= SHGFI_USEFILEATTRIBUTES;
        }
        let ok = unsafe {
            SHGetFileInfoW(PCWSTR(path.as_ptr()), attrs, Some(&mut info), std::mem::size_of::<SHFILEINFOW>() as u32, flags)
        };
        (ok != 0 && !info.hIcon.is_invalid()).then(|| icon_png(info.hIcon)).flatten()
    }

    pub fn file_icon_png(path: &Path) -> Option<Vec<u8>> {
        shell_icon(path.to_str()?, FILE_ATTRIBUTE_NORMAL, false)
    }

    /// 확장자(`txt`)나 `public.folder`/`public.data` 로 형식 아이콘을 얻는다. 파일이 없어도 된다.
    pub fn type_icon_png(file_type: &str) -> Option<Vec<u8>> {
        match file_type {
            "public.folder" => shell_icon("folder", FILE_ATTRIBUTE_DIRECTORY, true),
            "public.data" => shell_icon("file", FILE_ATTRIBUTE_NORMAL, true),
            ext => shell_icon(&format!("file.{ext}"), FILE_ATTRIBUTE_NORMAL, true),
        }
    }

    pub fn network_icon_png() -> Option<Vec<u8>> {
        com();
        let mut info = SHSTOCKICONINFO { cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
        unsafe { SHGetStockIconInfo(SIID_SERVER, SHGSI_ICON | SHGSI_LARGEICON, &mut info) }.ok()?;
        (!info.hIcon.is_invalid()).then(|| icon_png(info.hIcon)).flatten()
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use std::path::Path;

    pub fn file_icon_png(_: &Path) -> Option<Vec<u8>> {
        None
    }

    pub fn type_icon_png(_: &str) -> Option<Vec<u8>> {
        None
    }

    pub fn network_icon_png() -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod convert_tests {
    use super::bgra_to_rgba;

    #[test]
    fn swaps_channels_and_keeps_alpha() {
        assert_eq!(bgra_to_rgba(&[1, 2, 3, 200], None), vec![3, 2, 1, 200]);
    }

    #[test]
    fn mask_gives_alpha_to_old_icons() {
        // 알파가 전부 0 이면 마스크(0 = 보임)로 정한다.
        let bgra = [10, 20, 30, 0, 40, 50, 60, 0];
        let mask = [0, 0, 0, 0, 255, 255, 255, 0];
        assert_eq!(bgra_to_rgba(&bgra, Some(&mask)), vec![30, 20, 10, 255, 60, 50, 40, 0]);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn home_folder_icon_is_a_png() {
        let home = std::env::var_os("HOME").unwrap();
        let png = file_icon_png(Path::new(&home)).expect("아이콘");
        assert_eq!(&png[..4], b"\x89PNG");
    }

    #[test]
    fn type_icons_are_pngs() {
        for ty in ["public.folder", "txt", "public.data"] {
            let png = type_icon_png(ty).expect(ty);
            assert_eq!(&png[..4], b"\x89PNG", "{ty}");
        }
    }

    #[test]
    fn network_icon_is_a_png() {
        let png = network_icon_png().expect("아이콘");
        assert_eq!(&png[..4], b"\x89PNG");
    }
}
