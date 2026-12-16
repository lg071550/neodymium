#pragma once

#include <webgpu/webgpu.h>

struct SceneField {
  static constexpr int kPoles = 6;
  static constexpr int kSlabs = 12;

  float base[3] = {0, 0, 0};
  float plus[3] = {1, 1, 1};
  float minus[3] = {1, 1, 1};
  float strength = 0.0f;
  float phase = 0.0f;
  float spacing = 34.0f;
  float beads = 1.0f;
  bool light = false;

  int poleCount = 0;
  float poles[kPoles][4] = {};

  int slabCount = 0;
  float slabs[kSlabs][4] = {};
  float slabStyle[kSlabs][4] = {};
};

struct SceneFx {
  void init(WGPUDevice device, WGPUTextureFormat format, WGPUBindGroupLayout uniformLayout);

  void draw(WGPUQueue queue, WGPURenderPassEncoder pass, const SceneField& field);
  WGPURenderPipeline pipeline() const { return m_pipeline; }

private:
  WGPURenderPipeline m_pipeline = nullptr;
  WGPUBindGroupLayout m_layout = nullptr;
  WGPUBindGroup m_group = nullptr;
  WGPUBuffer m_uniforms = nullptr;
};
