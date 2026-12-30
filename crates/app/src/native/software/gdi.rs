use std::{io, mem::size_of_val, ops::Range};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetClipBox, GetDC, NULLREGION,
        ReleaseDC, SetDIBitsToDevice,
    },
};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

/// Copy a band of top-down 0x00RRGGBB pixels. A clipped window will need a
/// complete refresh when visible again.
pub(super) fn present(
    window: &Window,
    size: [usize; 2],
    pixels: &[u32],
    rows: Range<usize>,
) -> io::Result<bool> {
    if size.contains(&0) || rows.is_empty() {
        return Ok(false);
    }
    let (width, height) = (size[0], rows.len());
    let pixels = &pixels[rows.start * width..rows.end * width];
    let info = bitmap_info([width, height], pixels)?;
    let handle = window.window_handle().map_err(io::Error::other)?;
    let RawWindowHandle::Win32(native) = handle.as_raw() else {
        return Err(io::Error::other("O GDI requer uma janela Win32."));
    };
    let hwnd = native.hwnd.get() as HWND;

    // SAFETY: The borrowed window and the validated, DWORD-aligned pixels live
    // through the copy. Release the DC on this thread even if the copy fails.
    unsafe {
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return Err(io::Error::other("GetDC falhou ao acessar a janela."));
        }
        let lines = SetDIBitsToDevice(
            dc,
            0,
            rows.start as i32,
            width as u32,
            height as u32,
            0,
            0,
            0,
            height as u32,
            pixels.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
        );
        // A completely obscured window can legitimately receive no scan lines.
        let clipped = lines == 0 && GetClipBox(dc, &mut RECT::default()) == NULLREGION;
        if ReleaseDC(hwnd, dc) == 0 {
            return Err(io::Error::other("ReleaseDC falhou ao liberar a janela."));
        }
        if lines <= 0 && !clipped {
            return Err(io::Error::other(
                "SetDIBitsToDevice falhou ao exibir o quadro.",
            ));
        }
        Ok(!clipped)
    }
}

fn bitmap_info([width, height]: [usize; 2], pixels: &[u32]) -> io::Result<BITMAPINFO> {
    if width.checked_mul(height) != Some(pixels.len())
        || width > i32::MAX as usize
        || height > i32::MAX as usize
        || size_of_val(pixels) > u32::MAX as usize
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Dimensões inválidas para o quadro GDI.",
        ));
    }
    Ok(BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // Negative height puts row zero at the top.
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: size_of_val(pixels) as u32,
            ..Default::default()
        },
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_down_frame_needs_no_row_padding_or_flip() {
        let header = bitmap_info([3, 2], &[0; 6]).unwrap().bmiHeader;
        assert_eq!((header.biWidth, header.biHeight), (3, -2));
        assert_eq!((header.biBitCount, header.biSizeImage), (32, 24));
    }

    #[test]
    fn rejects_inconsistent_or_overflowing_frame_sizes() {
        assert!(bitmap_info([3, 2], &[0; 5]).is_err());
        assert!(bitmap_info([usize::MAX, 2], &[]).is_err());
    }
}
