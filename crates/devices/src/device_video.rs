//! Decodes a device's H.264 frames into CoreVideo buffers GPUI draws as they
//! are, turned upright in hardware when the screen is drawn sideways.
//!
//! GPUI's `surface` takes a Metal-compatible `420YpCbCr8BiPlanarFullRange`
//! buffer, so the decoder outputs that format and the picture goes to the GPU
//! without a copy through the CPU.
//!
//! VideoToolbox and CoreMedia are C APIs, so this module is the one place in
//! tern that needs `unsafe`. Every block states what it relies on.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Mutex;

use crate::device::{DecoderConfig, Feed, decoder_config};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, kCFAllocatorNull,
};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionCreateFromH264ParameterSets,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferGetWidthOfPlane,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession, VTPixelRotationSession, VTSession, VTSessionSetProperty,
    kVTPixelRotationPropertyKey_Rotation, kVTRotation_180, kVTRotation_CCW90, kVTRotation_CW90,
};

/// A decoded frame, with the stream it came from and how far it was turned.
/// CoreVideo buffers are reference counted and safe to hand between threads.
#[derive(Clone)]
pub struct Frame {
    pub buffer: CFRetained<CVPixelBuffer>,
    pub feed: Feed,
    /// Degrees clockwise the picture was turned from the frame the hub sent.
    pub degrees: i32,
}

impl Frame {
    /// Its width and height in pixels, as it is drawn.
    pub fn size(&self) -> (f32, f32) {
        (
            CVPixelBufferGetWidth(&self.buffer) as f32,
            CVPixelBufferGetHeight(&self.buffer) as f32,
        )
    }

    /// The size of the frame the hub sent, before it was turned.
    pub fn sent_size(&self) -> (f32, f32) {
        let (width, height) = self.size();
        match self.degrees {
            90 | -90 => (height, width),
            _ => (width, height),
        }
    }
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (width, height) = self.size();
        write!(
            f,
            "Frame({width}x{height}, {:?}, {}°)",
            self.feed, self.degrees
        )
    }
}

// SAFETY: CVPixelBuffer is a thread-safe CoreFoundation type.
unsafe impl Send for Frame {}

/// Turns avcC descriptions and AVCC frames into pixel buffers.
pub struct Decoder {
    session: CFRetained<VTDecompressionSession>,
    format: CFRetained<CMFormatDescription>,
    /// Where the output callback leaves the latest picture. Boxed so its
    /// address stays put for the callback.
    output: Box<Mutex<Option<CFRetained<CVPixelBuffer>>>>,
}

// SAFETY: a decompression session may be used from one thread at a time,
// which is how the video thread uses it.
unsafe impl Send for Decoder {}

impl Decoder {
    /// A decoder for the stream `avcc` describes, or `None` when VideoToolbox
    /// cannot decode it.
    pub fn new(avcc: &[u8]) -> Option<Self> {
        let config = decoder_config(avcc)?;
        let format = format_description(&config)?;
        let output: Box<Mutex<Option<CFRetained<CVPixelBuffer>>>> = Box::new(Mutex::new(None));
        let callback = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(on_output),
            decompressionOutputRefCon: (&*output as *const Mutex<Option<CFRetained<CVPixelBuffer>>>)
                as *mut c_void,
        };
        let attributes = surface_attributes();
        let mut session: *mut VTDecompressionSession = ptr::null_mut();
        // SAFETY: the pointers are valid for the call, and the refcon outlives
        // the session, which `Drop` invalidates first.
        let status = unsafe {
            VTDecompressionSession::create(
                None,
                &format,
                None,
                Some(attributes.as_opaque()),
                &callback,
                NonNull::from(&mut session),
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: a successful create returned a retained session.
        let session = unsafe { CFRetained::from_raw(NonNull::new(session)?) };
        Some(Self {
            session,
            format,
            output,
        })
    }

    /// Decodes one AVCC frame from `feed`, and returns the picture when it
    /// makes one.
    pub fn decode(&mut self, frame: &[u8], feed: Feed) -> Option<Frame> {
        let mut block: *mut CMBlockBuffer = ptr::null_mut();
        // SAFETY: the block points at `frame` without owning it, and the
        // decode below is synchronous, so the bytes outlive it.
        let status = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                frame.as_ptr() as *mut c_void,
                frame.len(),
                kCFAllocatorNull,
                ptr::null(),
                0,
                frame.len(),
                0,
                NonNull::from(&mut block),
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: a successful create returned a retained block buffer.
        let block = unsafe { CFRetained::from_raw(NonNull::new(block)?) };
        let size = frame.len();
        let mut sample: *mut CMSampleBuffer = ptr::null_mut();
        // SAFETY: the pointers are valid for the call.
        let status = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(&self.format),
                1,
                0,
                ptr::null(),
                1,
                &size,
                NonNull::from(&mut sample),
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: a successful create returned a retained sample buffer.
        let sample = unsafe { CFRetained::from_raw(NonNull::new(sample)?) };
        let mut info = VTDecodeInfoFlags(0);
        // SAFETY: synchronous decode; the callback writes into `output`.
        let status = unsafe {
            self.session
                .decode_frame(&sample, VTDecodeFrameFlags(0), ptr::null_mut(), &mut info)
        };
        if status != 0 {
            return None;
        }
        let buffer = self.output.lock().ok()?.take()?;
        Some(Frame {
            buffer,
            feed,
            degrees: 0,
        })
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: no decode runs while the decoder drops.
        unsafe { self.session.invalidate() };
    }
}

unsafe extern "C-unwind" fn on_output(
    refcon: *mut c_void,
    _frame_refcon: *mut c_void,
    status: i32,
    _info: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _presentation: CMTime,
    _duration: CMTime,
) {
    if status != 0 || image.is_null() || refcon.is_null() {
        return;
    }
    // SAFETY: the refcon is the decoder's output slot, alive while the session is.
    let output = unsafe { &*(refcon as *const Mutex<Option<CFRetained<CVPixelBuffer>>>) };
    // SAFETY: VideoToolbox passes a valid pixel buffer it keeps until the
    // callback returns; retaining keeps it beyond.
    let buffer = unsafe { CFRetained::retain(NonNull::new_unchecked(image as *mut CVPixelBuffer)) };
    if let Ok(mut slot) = output.lock() {
        *slot = Some(buffer);
    }
}

fn format_description(config: &DecoderConfig) -> Option<CFRetained<CMFormatDescription>> {
    let sets: Vec<&Vec<u8>> = config.sps.iter().chain(&config.pps).collect();
    let mut pointers: Vec<NonNull<u8>> = sets
        .iter()
        .map(|set| NonNull::new(set.as_ptr() as *mut u8))
        .collect::<Option<_>>()?;
    let mut sizes: Vec<usize> = sets.iter().map(|set| set.len()).collect();
    let mut format: *const CMFormatDescription = ptr::null();
    // SAFETY: the arrays hold `sets.len()` valid parameter sets.
    let status = unsafe {
        CMVideoFormatDescriptionCreateFromH264ParameterSets(
            None,
            sets.len(),
            NonNull::new(pointers.as_mut_ptr())?,
            NonNull::new(sizes.as_mut_ptr())?,
            i32::from(config.nal_length_size),
            NonNull::from(&mut format),
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: a successful create returned a retained description.
    Some(unsafe { CFRetained::from_raw(NonNull::new(format as *mut CMFormatDescription)?) })
}

/// Buffers GPUI can draw: biplanar 4:2:0, Metal-compatible, backed by an
/// IOSurface.
fn surface_attributes() -> CFRetained<CFDictionary<CFString, CFType>> {
    let format = CFNumber::new_i32(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange as i32);
    let metal = CFBoolean::new(true);
    let surface: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(&[], &[]);
    // SAFETY: the keys are CoreVideo's constants.
    let keys = unsafe {
        [
            kCVPixelBufferPixelFormatTypeKey,
            kCVPixelBufferMetalCompatibilityKey,
            kCVPixelBufferIOSurfacePropertiesKey,
        ]
    };
    let values: [&CFType; 3] = [format.as_ref(), metal.as_ref(), surface.as_ref()];
    CFDictionary::from_slices(&keys, &values)
}

/// The colors of `picture` at `points`, each from 0 to 1 across and down, as red,
/// green and blue the way GPUI's surface shader turns them. `None` for a picture
/// in another format, or whose pixels cannot be read.
pub fn colors_at<const N: usize>(
    picture: &CVPixelBuffer,
    points: [(f32, f32); N],
) -> Option<[[f32; 3]; N]> {
    if CVPixelBufferGetPixelFormatType(picture) != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange {
        return None;
    }
    // SAFETY: the buffer is valid, and unlocked below with the same flags.
    if unsafe { CVPixelBufferLockBaseAddress(picture, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return None;
    }
    // One byte of `plane`, whose pixels take `size` each, at a point.
    let byte = |plane: usize, size: usize, at: usize, (x, y): (f32, f32)| {
        let (width, height) = (
            CVPixelBufferGetWidthOfPlane(picture, plane),
            CVPixelBufferGetHeightOfPlane(picture, plane),
        );
        let place = |part: f32, whole: usize| {
            let last = whole.checked_sub(1)?;
            Some(((part * whole as f32).max(0.) as usize).min(last))
        };
        let (x, y) = (place(x, width)?, place(y, height)?);
        let base = CVPixelBufferGetBaseAddressOfPlane(picture, plane).cast::<u8>();
        if base.is_null() {
            return None;
        }
        let offset = y * CVPixelBufferGetBytesPerRowOfPlane(picture, plane) + x * size + at;
        // SAFETY: the buffer is locked, and the point is within the plane.
        Some(f32::from(unsafe { *base.add(offset) }) / 255.)
    };
    let color = |point| {
        let luma = byte(0, 1, 0, point)?;
        let (blue, red) = (byte(1, 2, 0, point)? - 0.5, byte(1, 2, 1, point)? - 0.5);
        Some([
            luma + 1.402 * red,
            luma - 0.3441 * blue - 0.7141 * red,
            luma + 1.772 * blue,
        ])
    };
    let colors = points.map(color);
    // SAFETY: it was locked above, and nothing reads it after this.
    unsafe { CVPixelBufferUnlockBaseAddress(picture, CVPixelBufferLockFlags::ReadOnly) };
    let mut found = [[0.; 3]; N];
    for (found, color) in found.iter_mut().zip(colors) {
        *found = color?.map(|part: f32| part.clamp(0., 1.));
    }
    Some(found)
}

/// Turns frames a quarter or a half, reusing its output buffers.
pub struct Rotator {
    session: CFRetained<VTPixelRotationSession>,
    degrees: i32,
}

// SAFETY: used from one thread at a time, like the decoder.
unsafe impl Send for Rotator {}

impl Rotator {
    pub fn new() -> Option<Self> {
        let mut session: *mut VTPixelRotationSession = ptr::null_mut();
        // SAFETY: the out pointer is valid.
        let status = unsafe { VTPixelRotationSession::create(None, NonNull::from(&mut session)) };
        if status != 0 {
            return None;
        }
        // SAFETY: a successful create returned a retained session.
        let session = unsafe { CFRetained::from_raw(NonNull::new(session)?) };
        Some(Self {
            session,
            degrees: 0,
        })
    }

    /// `frame` turned `degrees` clockwise: 0, 90, -90 or 180.
    pub fn rotate(&mut self, frame: &Frame, degrees: i32) -> Option<Frame> {
        if degrees == 0 {
            return Some(Frame {
                degrees: 0,
                ..frame.clone()
            });
        }
        if degrees != self.degrees {
            // SAFETY: the constants are VideoToolbox's rotation values.
            let value = unsafe {
                match degrees {
                    90 => kVTRotation_CW90,
                    -90 => kVTRotation_CCW90,
                    _ => kVTRotation_180,
                }
            };
            let session: &VTSession = self.session.as_ref();
            // SAFETY: the key and value are a documented pair.
            let status = unsafe {
                VTSessionSetProperty(
                    session,
                    kVTPixelRotationPropertyKey_Rotation,
                    Some(value.as_ref()),
                )
            };
            if status != 0 {
                return None;
            }
            self.degrees = degrees;
        }
        let (width, height) = (
            CVPixelBufferGetWidth(&frame.buffer),
            CVPixelBufferGetHeight(&frame.buffer),
        );
        let (width, height) = if degrees == 180 {
            (width, height)
        } else {
            (height, width)
        };
        let attributes = surface_attributes();
        let mut output: *mut CVPixelBuffer = ptr::null_mut();
        // SAFETY: the out pointer is valid.
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width,
                height,
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                Some(attributes.as_opaque()),
                NonNull::from(&mut output),
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: a successful create returned a retained buffer.
        let output = unsafe { CFRetained::from_raw(NonNull::new(output)?) };
        // SAFETY: both buffers are valid and sized for the turn.
        let status = unsafe { self.session.rotate_image(&frame.buffer, &output) };
        (status == 0).then_some(Frame {
            buffer: output,
            feed: frame.feed,
            degrees,
        })
    }
}

impl Drop for Rotator {
    fn drop(&mut self) {
        // SAFETY: no rotation runs while it drops.
        unsafe { self.session.invalidate() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small picture, red on the left and blue on the right.
    fn red_and_blue() -> CFRetained<CVPixelBuffer> {
        let attributes = surface_attributes();
        let mut buffer: *mut CVPixelBuffer = ptr::null_mut();
        // SAFETY: the out pointer is valid, and a successful create returned a
        // retained buffer.
        let buffer = unsafe {
            let status = CVPixelBufferCreate(
                None,
                4,
                4,
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                Some(attributes.as_opaque()),
                NonNull::from(&mut buffer),
            );
            assert_eq!(status, 0);
            CFRetained::from_raw(NonNull::new(buffer).unwrap())
        };
        // SAFETY: each byte written is within a row of its plane, while the
        // buffer is locked.
        unsafe {
            CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
            for (plane, rows) in [
                (0, [[76, 76, 29, 29]; 4].as_slice()),
                (1, &[[85, 255, 255, 107]; 2]),
            ] {
                let base = CVPixelBufferGetBaseAddressOfPlane(&buffer, plane).cast::<u8>();
                let stride = CVPixelBufferGetBytesPerRowOfPlane(&buffer, plane);
                for (row, bytes) in rows.iter().enumerate() {
                    ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(row * stride), 4);
                }
            }
            CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
        }
        buffer
    }

    #[test]
    fn a_pictures_colors_are_read_where_it_is_asked() {
        let picture = red_and_blue();
        // Also a point past its edges, which counts as on them.
        let colors = colors_at(&picture, [(0.1, 0.1), (0.9, 0.9), (1.5, -1.)]).unwrap();
        let near = |color: [f32; 3], wanted: [f32; 3]| {
            let far = color
                .iter()
                .zip(wanted)
                .any(|(one, other)| (one - other).abs() > 0.02);
            assert!(!far, "{color:?}, not {wanted:?}");
        };
        near(colors[0], [1., 0., 0.]);
        near(colors[1], [0., 0., 1.]);
        near(colors[2], [0., 0., 1.]);
    }
}
