//! macOS's own reader of pictures, for the photos of an iPhone. It runs only in
//! the photo reader, which is shut in: see the module above.

use elastos_photo::Picture;
use std::ffi::c_void;
use std::ptr::null;

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
    fn CFNumberCreate(allocator: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_calls: *const c_void,
        value_calls: *const c_void,
    ) -> Ref;
    fn CFRelease(object: Ref);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: Ref;
    fn CGColorSpaceCreateWithName(name: Ref) -> Ref;
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits: usize,
        row: usize,
        space: Ref,
        info: u32,
    ) -> Ref;
    fn CGContextDrawImage(context: Ref, place: Rect, image: Ref);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImageSourceCreateThumbnailFromImageAlways: Ref;
    static kCGImageSourceCreateThumbnailWithTransform: Ref;
    static kCGImageSourceThumbnailMaxPixelSize: Ref;
    fn CGImageSourceCreateWithData(data: Ref, options: Ref) -> Ref;
    fn CGImageSourceCreateThumbnailAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
}

/// `kCFNumberSInt64Type`.
const WHOLE_NUMBER: isize = 4;
/// `kCGImageAlphaNoneSkipLast`: red, green, blue and a byte that says nothing.
const FOUR_BYTES: u32 = 5;

/// One object of macOS, given back when it is dropped.
struct Held(Ref);

impl Held {
    fn new(object: Ref) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: only what a call gave to this process is held, once.
        unsafe { CFRelease(self.0) };
    }
}

/// The photo, the right way up, with a long side of `longest` at most.
pub(super) fn picture(photo: &[u8], longest: usize) -> Option<Picture> {
    let longest = i64::try_from(longest).ok()?;
    let length = isize::try_from(photo.len()).ok()?;
    // SAFETY: every pointer outlives the call that gets it, the data are copied
    // by the first one, and each object is given back once by `Held`. The
    // points are as many as the size that the drawing gets.
    unsafe {
        let data = Held::new(CFDataCreate(null(), photo.as_ptr(), length))?;
        let source = Held::new(CGImageSourceCreateWithData(data.0, null()))?;
        let number = std::ptr::from_ref(&longest).cast();
        let longest = Held::new(CFNumberCreate(null(), WHOLE_NUMBER, number))?;
        let names = [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceThumbnailMaxPixelSize,
        ];
        let values = [kCFBooleanTrue, kCFBooleanTrue, longest.0];
        let options = Held::new(CFDictionaryCreate(
            null(),
            names.as_ptr(),
            values.as_ptr(),
            3,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        ))?;
        let image = Held::new(CGImageSourceCreateThumbnailAtIndex(source.0, 0, options.0))?;
        let (width, height) = (CGImageGetWidth(image.0), CGImageGetHeight(image.0));
        if width == 0 || height == 0 || width.max(height) > 20_000 {
            return None;
        }
        let mut points = vec![0u8; width * height * 4];
        let space = Held::new(CGColorSpaceCreateWithName(kCGColorSpaceSRGB))?;
        let to = points.as_mut_ptr().cast();
        let context = CGBitmapContextCreate(to, width, height, 8, width * 4, space.0, FOUR_BYTES);
        let context = Held::new(context)?;
        let place = Rect {
            x: 0.0,
            y: 0.0,
            width: width as f64,
            height: height as f64,
        };
        CGContextDrawImage(context.0, place, image.0);
        drop(context);
        let rgb = points
            .chunks_exact(4)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        Picture::from_rgb(width, height, rgb)
    }
}

/// Whether a photo of an iPhone can be read here. Without its unpacker macOS
/// answers with a black picture and no error.
pub(super) fn can_read() -> bool {
    const FIRST: &[u8] = include_bytes!("first.heic");
    picture(FIRST, 64).is_some_and(|picture| {
        let sum: u64 = picture.rgb.iter().map(|value| u64::from(*value)).sum();
        sum / picture.rgb.len() as u64 > 20
    })
}
