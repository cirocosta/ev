//! The render pipeline: the shader compiles from source at run time (the
//! command-line Metal compiler is not part of every machine's toolchain),
//! and the pipeline state is built once.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSString, ns_string};
use objc2_metal::{
    MTLBlendFactor, MTLCompileOptions, MTLDevice, MTLLibrary, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState,
};

use super::{Device, MetalError, PIXEL_FORMAT};

const SOURCE: &str = include_str!("shader.metal");

pub(super) type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

/// Compiles the shader and builds the pipeline for BGRA8 targets with
/// premultiplied-alpha blending.
pub(super) fn build(device: &Device) -> Result<Pipeline, MetalError> {
    let options = MTLCompileOptions::new();
    let library = device
        .newLibraryWithSource_options_error(&NSString::from_str(SOURCE), Some(&options))
        .map_err(|e| {
            MetalError::new(format!(
                "compiling the shader: {}",
                e.localizedDescription()
            ))
        })?;
    let function = |name: &NSString| {
        library
            .newFunctionWithName(name)
            .ok_or_else(|| MetalError::new(format!("the shader has no function {name}")))
    };
    let descriptor = MTLRenderPipelineDescriptor::new();
    let vertex = function(ns_string!("quad_vertex"))?;
    let fragment = function(ns_string!("quad_fragment"))?;
    descriptor.setVertexFunction(Some(&*vertex));
    descriptor.setFragmentFunction(Some(&*fragment));

    let attachments = descriptor.colorAttachments();
    // SAFETY: attachment 0 always exists on a pipeline descriptor.
    let color = unsafe { attachments.objectAtIndexedSubscript(0) };
    color.setPixelFormat(PIXEL_FORMAT);
    color.setBlendingEnabled(true);
    color.setSourceRGBBlendFactor(MTLBlendFactor::One);
    color.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    color.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    color.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);

    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .map_err(|e| {
            MetalError::new(format!(
                "building the pipeline: {}",
                e.localizedDescription()
            ))
        })
}
