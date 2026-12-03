//! GPU → CPU readback of a single-sampled RGBA8 sokol image (row 0 = top).
//!
//! - Metal: sokol's render targets are `MTLStorageModePrivate`, so blit into a shared
//!   `MTLBuffer` on sokol's own command queue. Call **after** `sg::commit()` of the frame
//!   that rendered the image: our command buffer is queued behind sokol's.
//! - WebGL2: attach the texture to our own READ framebuffer, `glReadPixels`, flip rows, then
//!   `sg::reset_state_cache()`.
use crate::Image;
use sokol::gfx as sg;

/// Wrap one frame of Metal work in an autorelease pool (sokol's command buffer, encoders and
/// pass descriptors are autoreleased; headless callers have no run loop draining them).
#[cfg(target_os = "macos")]
pub fn with_pool<R>(f: impl FnOnce() -> R) -> R {
    objc2::rc::autoreleasepool(|_| f())
}
#[cfg(not(target_os = "macos"))]
pub fn with_pool<R>(f: impl FnOnce() -> R) -> R {
    f()
}

fn check(img: sg::Image) -> Result<(u32, u32), String> {
    if sg::query_image_state(img) != sg::ResourceState::Valid {
        return Err("readback: image is not valid".into());
    }
    if sg::query_image_sample_count(img) != 1 {
        return Err("readback: image is multisampled (read the resolve image)".into());
    }
    if sg::query_image_pixelformat(img) != sg::PixelFormat::Rgba8 {
        return Err(format!("readback: unsupported pixel format {:?} (need Rgba8)", sg::query_image_pixelformat(img)));
    }
    Ok((sg::query_image_width(img) as u32, sg::query_image_height(img) as u32))
}

/// A zeroed pixel buffer, or an error instead of an allocation abort (the wasm heap is at most
/// 2 GB and never shrinks).
fn alloc_pixels(w: u32, h: u32) -> Result<Vec<u8>, String> {
    let len = w as usize * h as usize * 4;
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| format!("readback: out of memory for a {w}x{h} image ({} MiB)", len >> 20))?;
    v.resize(len, 0);
    Ok(v)
}

#[cfg(target_os = "macos")]
pub fn read_rgba8(img: sg::Image) -> Result<Image, String> {
    use objc2::runtime::ProtocolObject;
    use objc2_metal::{
        MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue, MTLDevice,
        MTLOrigin, MTLResourceOptions, MTLSize, MTLTexture,
    };
    let (w, h) = check(img)?;
    let info = sg::mtl_query_image_info(img);
    let tex = info.tex[info.active_slot.clamp(0, info.tex.len() as i32 - 1) as usize];
    let (dev, queue) = (sg::mtl_device(), sg::mtl_command_queue());
    if tex.is_null() || dev.is_null() || queue.is_null() {
        return Err("readback: Metal texture/device/queue unavailable".into());
    }
    // SAFETY: sokol hands out bridged, live Objective-C objects of these protocol types; they
    // stay alive while sokol is set up and the image exists (we hold no reference beyond this call).
    let (tex, dev, queue) = unsafe {
        (
            &*(tex as *const ProtocolObject<dyn MTLTexture>),
            &*(dev as *const ProtocolObject<dyn MTLDevice>),
            &*(queue as *const ProtocolObject<dyn MTLCommandQueue>),
        )
    };
    let bpr = w as usize * 4;
    let buf =
        dev.newBufferWithLength_options(bpr * h as usize, MTLResourceOptions::StorageModeShared).ok_or("readback: newBuffer failed")?;
    let cb = queue.commandBuffer().ok_or("readback: commandBuffer failed")?;
    let blit = cb.blitCommandEncoder().ok_or("readback: blitCommandEncoder failed")?;
    // SAFETY: region and buffer sizes match the texture (checked RGBA8, w x h).
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
            tex,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
            MTLSize { width: w as usize, height: h as usize, depth: 1 },
            &buf,
            0,
            bpr,
            bpr * h as usize,
        );
    }
    blit.endEncoding();
    cb.commit();
    cb.waitUntilCompleted();
    if cb.status() != MTLCommandBufferStatus::Completed {
        return Err(format!("readback: command buffer failed: {:?}", cb.error()));
    }
    let len = bpr * h as usize;
    let mut rgba = alloc_pixels(w, h)?;
    // SAFETY: shared-storage buffer of exactly `len` bytes, GPU work completed.
    rgba.copy_from_slice(unsafe { std::slice::from_raw_parts(buf.contents().as_ptr() as *const u8, len) });
    Ok(Image { width: w, height: h, rgba })
}

#[cfg(target_os = "emscripten")]
#[allow(non_snake_case)]
mod gl {
    pub const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
    pub const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
    pub const GL_TEXTURE_2D: u32 = 0x0DE1;
    pub const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
    pub const GL_RGBA: u32 = 0x1908;
    pub const GL_UNSIGNED_BYTE: u32 = 0x1401;
    pub const GL_PACK_ALIGNMENT: u32 = 0x0D05;
    unsafe extern "C" {
        pub fn glGenFramebuffers(n: i32, fbs: *mut u32);
        pub fn glDeleteFramebuffers(n: i32, fbs: *const u32);
        pub fn glBindFramebuffer(target: u32, fb: u32);
        pub fn glFramebufferTexture2D(target: u32, att: u32, textarget: u32, tex: u32, level: i32);
        pub fn glCheckFramebufferStatus(target: u32) -> u32;
        pub fn glReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, pixels: *mut std::ffi::c_void);
        pub fn glPixelStorei(pname: u32, param: i32);
    }
}

#[cfg(target_os = "emscripten")]
pub fn read_rgba8(img: sg::Image) -> Result<Image, String> {
    use gl::*;
    let (w, h) = check(img)?;
    let info = sg::gl_query_image_info(img);
    let tex = info.tex[info.active_slot.clamp(0, info.tex.len() as i32 - 1) as usize];
    if tex == 0 {
        return Err("readback: image has no GL texture".into());
    }
    let mut out = Image { width: w, height: h, rgba: alloc_pixels(w, h)? };
    let mut fbo = 0u32;
    // SAFETY: plain GL calls on the current context; state is restored via reset_state_cache.
    let status = unsafe {
        glGenFramebuffers(1, &mut fbo);
        glBindFramebuffer(GL_READ_FRAMEBUFFER, fbo);
        glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
        let st = glCheckFramebufferStatus(GL_READ_FRAMEBUFFER);
        if st == GL_FRAMEBUFFER_COMPLETE {
            glPixelStorei(GL_PACK_ALIGNMENT, 1);
            glReadPixels(0, 0, w as i32, h as i32, GL_RGBA, GL_UNSIGNED_BYTE, out.rgba.as_mut_ptr() as *mut std::ffi::c_void);
        }
        glBindFramebuffer(GL_READ_FRAMEBUFFER, 0);
        glDeleteFramebuffers(1, &fbo);
        st
    };
    sg::reset_state_cache();
    if status != GL_FRAMEBUFFER_COMPLETE {
        return Err(format!("readback: read framebuffer incomplete ({status:#x})"));
    }
    out.flip_rows();
    Ok(out)
}

#[cfg(not(any(target_os = "macos", target_os = "emscripten")))]
pub fn read_rgba8(img: sg::Image) -> Result<Image, String> {
    let _ = check(img)?;
    Err("readback is implemented for Metal (macOS) and WebGL2 (emscripten) only".into())
}
