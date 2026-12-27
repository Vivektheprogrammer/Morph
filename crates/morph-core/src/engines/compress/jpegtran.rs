//! Lossless JPEG optimization, equivalent to `jpegtran -optimize -progressive`.
//!
//! The DCT coefficients are copied as they are and only their entropy coding is
//! rebuilt, so the decoded pixels are identical.

use mozjpeg_sys::*;
use std::os::raw::{c_int, c_ulong, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};

extern "C" {
    fn free(pointer: *mut c_void);
}

/// libjpeg's default handler calls `exit`; unwind to `catch_unwind` instead.
unsafe extern "C-unwind" fn fail(_: &mut jpeg_common_struct) {
    std::panic::resume_unwind(Box::new(()));
}

/// Warnings are counted by libjpeg and checked afterwards, never printed.
unsafe extern "C-unwind" fn quiet(_: &mut jpeg_common_struct) {}

/// Frees libjpeg state on every exit path, including unwinding.
struct State {
    source: Box<jpeg_decompress_struct>,
    target: Box<jpeg_compress_struct>,
    output: *mut u8,
    output_len: c_ulong,
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: destroying a zeroed or partly initialised object is a no-op
        // in libjpeg, and `output` is either null or allocated by it.
        unsafe {
            jpeg_destroy_compress(&mut self.target);
            jpeg_destroy_decompress(&mut self.source);
            if !self.output.is_null() {
                free(self.output.cast());
            }
        }
    }
}

/// Returns `None` when the file cannot be rewritten without losing something:
/// it is damaged, or carries extra data after the image.
pub(super) fn optimize(data: &[u8]) -> Option<Vec<u8>> {
    let length = c_ulong::try_from(data.len()).ok()?;

    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the structs are zero-initialised as libjpeg expects, `errors`
        // and `data` outlive them, and every failure unwinds out of this block.
        unsafe {
            let mut errors: Box<jpeg_error_mgr> = Box::new(std::mem::zeroed());
            jpeg_std_error(&mut errors);
            errors.error_exit = Some(fail);
            errors.output_message = Some(quiet);

            let mut state = State {
                source: Box::new(std::mem::zeroed()),
                target: Box::new(std::mem::zeroed()),
                output: std::ptr::null_mut(),
                output_len: 0,
            };
            state.source.common.err = &mut *errors;
            state.target.common.err = &mut *errors;
            jpeg_CreateDecompress(
                &mut *state.source,
                JPEG_LIB_VERSION,
                std::mem::size_of::<jpeg_decompress_struct>(),
            );
            jpeg_CreateCompress(
                &mut *state.target,
                JPEG_LIB_VERSION,
                std::mem::size_of::<jpeg_compress_struct>(),
            );

            jpeg_mem_src(&mut state.source, data.as_ptr(), length);
            // Keep EXIF, ICC, comments and the rest.
            jpeg_save_markers(&mut state.source, 0xFE, 0xFFFF);
            for marker in 0xE0..=0xEF {
                jpeg_save_markers(&mut state.source, marker, 0xFFFF);
            }
            jpeg_read_header(&mut state.source, true as boolean);
            let coefficients = jpeg_read_coefficients(&mut state.source);
            jpeg_copy_critical_parameters(&state.source, &mut state.target);
            jpeg_simple_progression(&mut state.target);
            state.target.optimize_coding = true as boolean;
            // The original APP0 and APP14 markers are copied below instead.
            state.target.write_JFIF_header = false as boolean;
            state.target.write_Adobe_marker = false as boolean;

            jpeg_mem_dest(&mut state.target, &mut state.output, &mut state.output_len);
            jpeg_write_coefficients(&mut state.target, coefficients);
            let mut marker = state.source.marker_list;
            while !marker.is_null() {
                jpeg_write_marker(
                    &mut state.target,
                    c_int::from((*marker).marker),
                    (*marker).data,
                    (*marker).data_length,
                );
                marker = (*marker).next;
            }
            jpeg_finish_compress(&mut state.target);
            jpeg_finish_decompress(&mut state.source);

            let trailing = (*state.source.src).bytes_in_buffer;
            if errors.num_warnings > 0 || trailing > 0 || state.output.is_null() {
                return None;
            }
            Some(std::slice::from_raw_parts(state.output, state.output_len as usize).to_vec())
        }
    }))
    .ok()
    .flatten()
}
