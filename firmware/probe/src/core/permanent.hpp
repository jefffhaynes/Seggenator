#pragma once

#include <array>
#include <cstddef>
#include <memory>
#include <utility>

namespace dseg::core {

/// Room for one object that is created once, when the program is ready for it, and never
/// destroyed. A plain static object would come with a destructor to register, for an exit that
/// firmware does not have.
template <typename Object>
class Permanent {
 public:
  template <typename... Arguments>
  Object& create(Arguments&&... arguments) {
    void* const room = storage_.data();
    return *std::construct_at(static_cast<Object*>(room), std::forward<Arguments>(arguments)...);
  }

 private:
  alignas(Object) std::array<std::byte, sizeof(Object)> storage_{};
};

}  // namespace dseg::core
