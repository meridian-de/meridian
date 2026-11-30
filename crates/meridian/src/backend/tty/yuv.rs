//! How a display plane turns a client's YUV buffer into colors. The plane does
//! it instead of the GPU, so it has to use the equations the buffer was made
//! by, or what shows is subtly the wrong color with nothing to tell.

use meridian_kms::{KmsError, Plane, Request};
use meridian_vulkan::{self as vulkan, Encoding, Matrix};

use crate::scene::ClientBuffer;

enum Event {
    Nothing,
    Not,
    Values(u64, u64),
}

fn told(plane: &Plane, encoding: Encoding) -> Event {
    let (Some(matrix), Some(range)) = (
        plane.props.get("COLOR_ENCODING"),
        plane.props.get("COLOR_RANGE"),
    ) else {
        return Event::Nothing;
    };
    let matrix_name = match encoding.matrix {
        Matrix::Bt601 => "ITU-R BT.601 YCbCr",
        Matrix::Bt709 => "ITU-R BT.709 YCbCr",
        Matrix::Bt2020 => "ITU-R BT.2020 YCbCr",
    };
    let range_name = if encoding.full_range {
        "YCbCr full range"
    } else {
        "YCbCr limited range"
    };
    match (matrix.enum_value(matrix_name), range.enum_value(range_name)) {
        (Some(matrix), Some(range)) => Event::Values(matrix, range),
        _ => Event::Not,
    }
}

fn is_yuv(held: &ClientBuffer) -> bool {
    vulkan::format_of(held.dmabuf.format().fourcc).is_some_and(|format| format.yuv)
}

/// Whether `plane` shows `held` in the colors it holds. `fixed_bt601` for a
/// card known to read YUV as BT.601 in limited range with no way to ask for
/// anything else. A plane with no properties on another card reads it some way
/// nothing tells, so it is drawn instead.
pub(super) fn reads_rightly(plane: &Plane, fixed_bt601: bool, held: &ClientBuffer) -> bool {
    if !is_yuv(held) {
        return true;
    }
    match told(plane, held.encoding) {
        Event::Values(..) => true,
        Event::Not => false,
        Event::Nothing => {
            fixed_bt601
                && held.encoding
                    == (Encoding {
                        matrix: Matrix::Bt601,
                        full_range: false,
                    })
        }
    }
}

pub(super) fn set_encoding(
    request: &mut Request,
    plane: &Plane,
    held: &ClientBuffer,
) -> Result<(), KmsError> {
    if is_yuv(held)
        && let Event::Values(matrix, range) = told(plane, held.encoding)
    {
        request.set(plane.handle, &plane.props, "COLOR_ENCODING", matrix)?;
        request.set(plane.handle, &plane.props, "COLOR_RANGE", range)?;
    }
    Ok(())
}
