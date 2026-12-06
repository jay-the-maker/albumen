// SPDX-License-Identifier: Apache-2.0

//! HEIC, CR3, and DNG through macOS ImageIO.
//!
//! The bytes are already in memory. ImageIO never receives a path, so it
//! cannot write the photo root. A thumbnail is requested with the EXIF
//! orientation already applied and is drawn into an 8-bit sRGB buffer.
//! No extra crate is linked: these are the system frameworks.

use std::ffi::{c_void, CStr};
use std::os::raw::c_char;

use image::{Rgb, RgbImage};

pub(super) struct ImageioStill {
    pub image: RgbImage,
    pub orientation: u16,
    pub datetime_original: Option<String>,
}

type CFIndex = isize;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CGImageSourceRef = *mut c_void;
type CGImageRef = *mut c_void;
type CGContextRef = *mut c_void;
type CGColorSpaceRef = *mut c_void;
type CGDataProviderRef = *mut c_void;
type CGImageDestinationRef = *mut c_void;

#[repr(C)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[repr(C)]
struct CFDictionaryKeyCallBacks {
    version: CFIndex,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
    hash: *const c_void,
}

#[repr(C)]
struct CFDictionaryValueCallBacks {
    version: CFIndex,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
}

const CF_STRING_UTF8: u32 = 0x0800_0100;
/// `kCFNumberSInt32Type`.
const CF_NUMBER_INT32: i32 = 3;
/// `kCGImageAlphaPremultipliedLast`.
const ALPHA_PREMULTIPLIED_LAST: u32 = 1;
/// `kCGBitmapByteOrder32Big`. With premultiplied-last this is R, G, B, A in memory.
const BYTE_ORDER_32_BIG: u32 = 4 << 12;
/// `kCGBlendModeCopy`.
const BLEND_COPY: i32 = 17;
/// Used when ImageIO does not report the pixel size.
const THUMBNAIL_EDGE_FALLBACK: i32 = 2048;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: CFIndex) -> *mut c_void;
    fn CFDataCreateMutable(allocator: *const c_void, capacity: CFIndex) -> *mut c_void;
    fn CFDataGetLength(data: *const c_void) -> CFIndex;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(value: *const c_void);
    fn CFGetTypeID(value: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFStringGetCString(
        value: *const c_void,
        buffer: *mut c_char,
        size: CFIndex,
        encoding: u32,
    ) -> u8;
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        text: *const c_char,
        encoding: u32,
    ) -> *mut c_void;
    fn CFDictionaryGetValue(dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        count: CFIndex,
        key_callbacks: *const CFDictionaryKeyCallBacks,
        value_callbacks: *const CFDictionaryValueCallBacks,
    ) -> *mut c_void;
    fn CFNumberCreate(
        allocator: *const c_void,
        number_type: i32,
        value: *const c_void,
    ) -> *mut c_void;
    fn CFNumberGetValue(number: *const c_void, number_type: i32, value: *mut c_void) -> u8;
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGColorSpaceCreateWithName(name: CFStringRef) -> CGColorSpaceRef;
    fn CGImageGetWidth(image: CGImageRef) -> usize;
    fn CGImageGetHeight(image: CGImageRef) -> usize;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGContextTranslateCTM(context: CGContextRef, tx: f64, ty: f64);
    fn CGContextScaleCTM(context: CGContextRef, sx: f64, sy: f64);
    fn CGContextSetBlendMode(context: CGContextRef, mode: i32);
    fn CGContextDrawImage(context: CGContextRef, rect: CGRect, image: CGImageRef);
    static kCGColorSpaceSRGB: CFStringRef;
    fn CGDataProviderCreateWithData(
        info: *mut c_void,
        data: *const c_void,
        size: usize,
        release: *const c_void,
    ) -> CGDataProviderRef;
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
        provider: CGDataProviderRef,
        decode: *const f64,
        should_interpolate: u8,
        intent: i32,
    ) -> CGImageRef;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithData(
        data: *const c_void,
        options: CFDictionaryRef,
    ) -> CGImageSourceRef;
    fn CGImageSourceCreateImageAtIndex(
        source: CGImageSourceRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CGImageRef;
    fn CGImageSourceCreateThumbnailAtIndex(
        source: CGImageSourceRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CGImageRef;
    fn CGImageSourceCopyPropertiesAtIndex(
        source: CGImageSourceRef,
        index: usize,
        options: CFDictionaryRef,
    ) -> CFDictionaryRef;
    fn CGImageDestinationCreateWithData(
        data: *mut c_void,
        type_id: CFStringRef,
        count: usize,
        options: CFDictionaryRef,
    ) -> CGImageDestinationRef;
    fn CGImageDestinationAddImage(
        destination: CGImageDestinationRef,
        image: CGImageRef,
        properties: CFDictionaryRef,
    );
    fn CGImageDestinationFinalize(destination: CGImageDestinationRef) -> u8;
    static kCGImagePropertyOrientation: CFStringRef;
    static kCGImagePropertyPixelWidth: CFStringRef;
    static kCGImagePropertyPixelHeight: CFStringRef;
    static kCGImagePropertyExifDictionary: CFStringRef;
    static kCGImagePropertyExifDateTimeOriginal: CFStringRef;
    static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
    static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
    static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: *const c_void;
}

struct Released(*const c_void);

impl Drop for Released {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

pub(super) fn decode(bytes: &[u8]) -> Result<ImageioStill, String> {
    let length = isize::try_from(bytes.len()).map_err(|_| "file is too large to decode")?;
    if length == 0 {
        return Err("ImageIO received an empty file".to_string());
    }
    unsafe { decode_bytes(bytes, length) }
}

unsafe fn decode_bytes(bytes: &[u8], length: isize) -> Result<ImageioStill, String> {
    let data = Released(unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), length) });
    if data.0.is_null() {
        return Err("ImageIO could not read the file bytes".to_string());
    }
    let source = Released(unsafe { CGImageSourceCreateWithData(data.0, std::ptr::null()) });
    if source.0.is_null() {
        return Err("ImageIO did not recognize the still".to_string());
    }
    let source_ref = source.0 as CGImageSourceRef;
    let properties =
        Released(unsafe { CGImageSourceCopyPropertiesAtIndex(source_ref, 0, std::ptr::null()) });
    let datetime_original = datetime_of(properties.0);
    let max_pixel = thumbnail_edge(properties.0);
    let options = thumbnail_options(max_pixel)?;
    let thumbnail = unsafe { CGImageSourceCreateThumbnailAtIndex(source_ref, 0, options.0) };
    // The thumbnail request asks ImageIO to apply EXIF orientation. The
    // full-image fallback does not, so the caller rotates only that path.
    let (image, orientation) = if !thumbnail.is_null() {
        (Released(thumbnail), 1u16)
    } else {
        let full = unsafe { CGImageSourceCreateImageAtIndex(source_ref, 0, std::ptr::null()) };
        if full.is_null() {
            return Err("ImageIO did not decode a still image".to_string());
        }
        (Released(full), orientation_of(properties.0))
    };
    let rgb = copy_pixels(image.0 as CGImageRef)?;
    Ok(ImageioStill {
        image: rgb,
        orientation,
        datetime_original,
    })
}

unsafe fn copy_pixels(image: CGImageRef) -> Result<RgbImage, String> {
    let width = unsafe { CGImageGetWidth(image) };
    let height = unsafe { CGImageGetHeight(image) };
    if width == 0 || height == 0 {
        return Err("ImageIO decoded an empty still".to_string());
    }
    let row = width
        .checked_mul(4)
        .ok_or_else(|| "ImageIO image is too large".to_string())?;
    let bytes = row
        .checked_mul(height)
        .ok_or_else(|| "ImageIO image is too large".to_string())?;
    let mut buffer = vec![0u8; bytes + 16];
    let address = buffer.as_mut_ptr() as usize;
    let aligned = (address + 15) & !15;
    let offset = aligned - address;
    let pixels = unsafe { buffer.as_mut_ptr().add(offset) };
    let named = unsafe { CGColorSpaceCreateWithName(kCGColorSpaceSRGB) };
    let space = Released(if named.is_null() {
        unsafe { CGColorSpaceCreateDeviceRGB() }
    } else {
        named
    });
    if space.0.is_null() {
        return Err("ImageIO could not open an sRGB color space".to_string());
    }
    let context = Released(unsafe {
        CGBitmapContextCreate(
            pixels.cast(),
            width,
            height,
            8,
            row,
            space.0 as CGColorSpaceRef,
            ALPHA_PREMULTIPLIED_LAST | BYTE_ORDER_32_BIG,
        )
    });
    if context.0.is_null() {
        return Err("ImageIO could not draw the still".to_string());
    }
    let context_ref = context.0 as CGContextRef;
    unsafe {
        CGContextSetBlendMode(context_ref, BLEND_COPY);
        // CoreGraphics puts the origin at the bottom left. Flip so row 0 is the top.
        CGContextTranslateCTM(context_ref, 0.0, height as f64);
        CGContextScaleCTM(context_ref, 1.0, -1.0);
        CGContextDrawImage(
            context_ref,
            CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: width as f64,
                    height: height as f64,
                },
            },
            image,
        );
    }
    let mut rgb = RgbImage::new(width as u32, height as u32);
    for y in 0..height {
        for x in 0..width {
            let index = offset + y * row + x * 4;
            let sample = &buffer[index..index + 4];
            let (red, green, blue) = unpremultiply(sample[0], sample[1], sample[2], sample[3]);
            rgb.put_pixel(x as u32, y as u32, Rgb([red, green, blue]));
        }
    }
    drop(context);
    Ok(rgb)
}

fn unpremultiply(red: u8, green: u8, blue: u8, alpha: u8) -> (u8, u8, u8) {
    if alpha == 255 {
        (red, green, blue)
    } else if alpha == 0 {
        (0, 0, 0)
    } else {
        let scale = |channel: u8| ((u16::from(channel) * 255) / u16::from(alpha)).min(255) as u8;
        (scale(red), scale(green), scale(blue))
    }
}

unsafe fn thumbnail_edge(properties: CFDictionaryRef) -> i32 {
    let width = dimension(properties, unsafe { kCGImagePropertyPixelWidth });
    let height = dimension(properties, unsafe { kCGImagePropertyPixelHeight });
    match (width, height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => width.max(height),
        _ => THUMBNAIL_EDGE_FALLBACK,
    }
}

unsafe fn dimension(properties: CFDictionaryRef, key: CFStringRef) -> Option<i32> {
    if properties.is_null() {
        return None;
    }
    number_i32(unsafe { CFDictionaryGetValue(properties, key) })
}

unsafe fn thumbnail_options(max_pixel: i32) -> Result<Released, String> {
    let mut max_pixel = max_pixel.max(1);
    let size = Released(unsafe {
        CFNumberCreate(
            std::ptr::null(),
            CF_NUMBER_INT32,
            std::ptr::addr_of_mut!(max_pixel).cast(),
        )
    });
    if size.0.is_null() {
        return Err("ImageIO could not record the thumbnail size".to_string());
    }
    let keys = [
        unsafe { kCGImageSourceCreateThumbnailFromImageAlways },
        unsafe { kCGImageSourceCreateThumbnailWithTransform },
        unsafe { kCGImageSourceThumbnailMaxPixelSize },
    ];
    let values = [unsafe { kCFBooleanTrue }, unsafe { kCFBooleanTrue }, size.0];
    let dict = Released(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            keys.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    });
    if dict.0.is_null() {
        return Err("ImageIO could not build thumbnail options".to_string());
    }
    Ok(dict)
}

unsafe fn orientation_of(properties: CFDictionaryRef) -> u16 {
    if properties.is_null() {
        return 1;
    }
    let value = unsafe { CFDictionaryGetValue(properties, kCGImagePropertyOrientation) };
    let Some(number) = number_i32(value) else {
        return 1;
    };
    if (1..=8).contains(&number) {
        number as u16
    } else {
        1
    }
}

unsafe fn datetime_of(properties: CFDictionaryRef) -> Option<String> {
    if properties.is_null() {
        return None;
    }
    let exif = unsafe { CFDictionaryGetValue(properties, kCGImagePropertyExifDictionary) };
    if exif.is_null() || unsafe { CFGetTypeID(exif) } != unsafe { CFDictionaryGetTypeID() } {
        return None;
    }
    let value = unsafe { CFDictionaryGetValue(exif, kCGImagePropertyExifDateTimeOriginal) };
    cfstring(value)
}

unsafe fn number_i32(value: *const c_void) -> Option<i32> {
    if value.is_null() || unsafe { CFGetTypeID(value) } != unsafe { CFNumberGetTypeID() } {
        return None;
    }
    let mut number = 0i32;
    let ok = unsafe {
        CFNumberGetValue(
            value,
            CF_NUMBER_INT32,
            std::ptr::addr_of_mut!(number).cast(),
        )
    };
    if ok == 0 {
        None
    } else {
        Some(number)
    }
}

unsafe fn cfstring(value: *const c_void) -> Option<String> {
    if value.is_null() || unsafe { CFGetTypeID(value) } != unsafe { CFStringGetTypeID() } {
        return None;
    }
    let mut buffer = [0u8; 64];
    let ok = unsafe {
        CFStringGetCString(
            value,
            buffer.as_mut_ptr().cast(),
            buffer.len() as CFIndex,
            CF_STRING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    let text = unsafe { CStr::from_ptr(buffer.as_ptr().cast()) };
    text.to_str().ok().map(str::to_string)
}

/// Write a synthetic HEIC in memory. Tests use it to build a fixture.
/// The pixels are the stored orientation; ImageIO records `orientation`.
pub fn encode_heic_fixture(
    image: &RgbImage,
    orientation: u16,
    datetime: Option<&str>,
) -> Result<Vec<u8>, String> {
    unsafe { encode_container(image, "public.heic", orientation, datetime) }
}

/// Write a synthetic TIFF in memory. Tests use it to exercise ImageIO decode.
pub fn encode_tiff_fixture(
    image: &RgbImage,
    orientation: u16,
    datetime: Option<&str>,
) -> Result<Vec<u8>, String> {
    unsafe { encode_container(image, "public.tiff", orientation, datetime) }
}

unsafe fn encode_container(
    image: &RgbImage,
    uti_name: &str,
    orientation: u16,
    datetime: Option<&str>,
) -> Result<Vec<u8>, String> {
    let (width, height) = image.dimensions();
    let width = width as usize;
    let height = height as usize;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in image.pixels() {
        rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
    }
    let space = Released(unsafe { CGColorSpaceCreateDeviceRGB() });
    if space.0.is_null() {
        return Err("ImageIO could not open a color space".to_string());
    }
    let provider = Released(unsafe {
        CGDataProviderCreateWithData(
            std::ptr::null_mut(),
            rgba.as_ptr().cast(),
            rgba.len(),
            std::ptr::null(),
        )
    });
    if provider.0.is_null() {
        return Err("ImageIO could not wrap the fixture pixels".to_string());
    }
    let cg_image = Released(unsafe {
        CGImageCreate(
            width,
            height,
            8,
            32,
            width * 4,
            space.0 as CGColorSpaceRef,
            ALPHA_PREMULTIPLIED_LAST | BYTE_ORDER_32_BIG,
            provider.0 as CGDataProviderRef,
            std::ptr::null(),
            0,
            0,
        )
    });
    if cg_image.0.is_null() {
        return Err("ImageIO could not build the fixture image".to_string());
    }
    let data = Released(unsafe { CFDataCreateMutable(std::ptr::null(), 0) });
    if data.0.is_null() {
        return Err("ImageIO could not allocate the fixture".to_string());
    }
    let uti = cstring(uti_name)?;
    let uti_ref = Released(unsafe {
        CFStringCreateWithCString(std::ptr::null(), uti.as_ptr(), CF_STRING_UTF8)
    });
    if uti_ref.0.is_null() {
        return Err("ImageIO could not name the HEIC type".to_string());
    }
    let destination = Released(unsafe {
        CGImageDestinationCreateWithData(data.0 as *mut c_void, uti_ref.0, 1, std::ptr::null())
    });
    if destination.0.is_null() {
        return Err("ImageIO could not create the fixture".to_string());
    }
    let properties = metadata_dictionary(orientation, datetime)?;
    unsafe {
        CGImageDestinationAddImage(
            destination.0 as CGImageDestinationRef,
            cg_image.0 as CGImageRef,
            properties.0,
        );
    }
    let finished = unsafe { CGImageDestinationFinalize(destination.0 as CGImageDestinationRef) };
    if finished == 0 {
        return Err("ImageIO did not finish the fixture".to_string());
    }
    let size = unsafe { CFDataGetLength(data.0) };
    if size <= 0 {
        return Err("ImageIO wrote an empty fixture".to_string());
    }
    let ptr = unsafe { CFDataGetBytePtr(data.0) };
    if ptr.is_null() {
        return Err("ImageIO wrote an empty fixture".to_string());
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, size as usize) }.to_vec();
    drop(destination);
    drop(cg_image);
    Ok(bytes)
}

unsafe fn metadata_dictionary(
    orientation: u16,
    datetime: Option<&str>,
) -> Result<Released, String> {
    let mut number = i32::from(orientation);
    if !(1..=8).contains(&orientation) {
        number = 1;
    }
    let orientation_number = Released(unsafe {
        CFNumberCreate(
            std::ptr::null(),
            CF_NUMBER_INT32,
            std::ptr::addr_of!(number).cast(),
        )
    });
    if orientation_number.0.is_null() {
        return Err("ImageIO could not record orientation".to_string());
    }
    let mut keys = vec![unsafe { kCGImagePropertyOrientation }];
    let mut values = vec![orientation_number.0];
    let date = datetime.map(|text| cstring(text)).transpose()?;
    let date_string = if let Some(date) = &date {
        let string = Released(unsafe {
            CFStringCreateWithCString(std::ptr::null(), date.as_ptr(), CF_STRING_UTF8)
        });
        if string.0.is_null() {
            return Err("ImageIO could not record DateTimeOriginal".to_string());
        }
        Some(string)
    } else {
        None
    };
    let exif = if let Some(date_string) = &date_string {
        let exif_keys = [unsafe { kCGImagePropertyExifDateTimeOriginal }];
        let exif_values = [date_string.0];
        let dict = Released(unsafe {
            CFDictionaryCreate(
                std::ptr::null(),
                exif_keys.as_ptr(),
                exif_values.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
        });
        if dict.0.is_null() {
            return Err("ImageIO could not record DateTimeOriginal".to_string());
        }
        Some(dict)
    } else {
        None
    };
    if let Some(exif) = &exif {
        keys.push(unsafe { kCGImagePropertyExifDictionary });
        values.push(exif.0);
    }
    let dict = Released(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            keys.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    });
    if dict.0.is_null() {
        return Err("ImageIO could not record still metadata".to_string());
    }
    drop(orientation_number);
    drop(date_string);
    drop(exif);
    // The dictionary retains its values. Dropping the inputs is safe after
    // the dictionary exists, and the dictionary itself is returned.
    Ok(dict)
}

fn cstring(text: &str) -> Result<std::ffi::CString, String> {
    std::ffi::CString::new(text).map_err(|_| "metadata text contained a NUL".to_string())
}
