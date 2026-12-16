#pragma once
#include <cstring>
#include <type_traits>
#include <vector>

template<class T> class UploadCache {
  static_assert(std::is_trivially_copyable_v<T>);
  std::vector<T> previous;
public:
  bool changed(const std::vector<T>& data) {
    if(previous.size()==data.size() && (data.empty() ||
        std::memcmp(previous.data(),data.data(),data.size()*sizeof(T))==0)) return false;
    previous=data;
    return true;
  }
};
