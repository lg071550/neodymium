#pragma once

#include <webgpu/webgpu.h>
#include <cstdint>

struct BackdropInstance {
  float rect[4];
  float params[4];
};

struct PostFx {
  float grain = 0.0f;
  float vignette = 0.0f;
  float vigCx = 0.5f, vigCy = 0.35f;
  float vigRx = 1.3f, vigRy = 0.95f;
  float vigStart = 0.58f;
  float bloom = 0.0f;
  float bloomThreshold = 0.30f;
  float bloomKnee = 0.15f;
  float bloomRadius = 12.0f;
};

struct Effects {
  static constexpr uint32_t kMaxBackdrops = 16;

  void init(WGPUDevice device, WGPUTextureFormat format, WGPUBindGroupLayout uniformLayout);

  void resize(int physW, int physH);
  WGPUTextureView sceneView() const { return m_sceneView; }

  void upload(WGPUQueue queue, const BackdropInstance* b, uint32_t count, float dpr);
  uint32_t count() const { return m_count; }

  void blur(WGPUCommandEncoder enc, WGPUBindGroup uniforms, uint32_t i) const;

  void draw(WGPURenderPassEncoder pass, uint32_t i) const;

  void post(WGPUCommandEncoder enc, WGPUTextureView target, WGPUBindGroup uniforms,
            WGPUQueue queue, const PostFx& fx, float dpr);

private:
  void releaseTargets();
  void pass(WGPUCommandEncoder enc, WGPUTextureView dst, WGPURenderPipeline pipe,
            WGPUBindGroup uniforms, WGPUBindGroup group, const uint32_t* offset) const;

  WGPUDevice m_device = nullptr;
  WGPUTextureFormat m_format = WGPUTextureFormat_Undefined;
  int m_w = 0, m_h = 0, m_hw = 0, m_hh = 0, m_qw = 0, m_qh = 0;

  WGPUTexture m_scene = nullptr, m_blurA = nullptr, m_blurB = nullptr,
              m_bloomA = nullptr, m_bloomB = nullptr;
  WGPUTextureView m_sceneView = nullptr, m_blurAView = nullptr, m_blurBView = nullptr,
                  m_bloomAView = nullptr, m_bloomBView = nullptr;
  WGPUSampler m_sampler = nullptr;

  WGPURenderPipeline m_blurPipe = nullptr, m_backdropPipe = nullptr, m_postPipe = nullptr,
                     m_brightPipe = nullptr;
  WGPUBindGroupLayout m_blurLayout = nullptr, m_storageLayout = nullptr,
                      m_texLayout = nullptr, m_postLayout = nullptr, m_brightLayout = nullptr;
  WGPUBindGroup m_blurH = nullptr, m_blurV = nullptr, m_backdropTex = nullptr,
                m_postGroup = nullptr, m_storageGroup = nullptr,
                m_brightGroup = nullptr, m_bloomH = nullptr, m_bloomV = nullptr;

  WGPUBuffer m_blurUniforms = nullptr;
  WGPUBuffer m_bloomUniforms = nullptr;
  WGPUBuffer m_postUniforms = nullptr;
  WGPUBuffer m_instances = nullptr;
  uint32_t m_count = 0;
};
