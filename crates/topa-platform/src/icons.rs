//! OS 가 파일·폴더에 쓰는 기본 아이콘을 PNG 로 꺼낸다.
//!
//! macOS 는 파인더가 쓰는 아이콘(다운로드·문서 같은 특수 폴더 그림 포함)을 그대로 가져온다.
//! 다른 OS 는 아직 구현이 없어 `None` 을 돌려주고, 화면은 대체 그림을 쓴다.
//! (Windows 는 셸 아이콘 API 로 같은 인터페이스를 채울 예정.)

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

#[cfg(not(target_os = "macos"))]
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
