#pragma once

namespace dseg::core {

/// A member function bound to an object, to be called later without knowing either: for code that
/// has to start work in a layer above its own. Costs two words and an indirect call. The object has
/// to outlive it.
class Callback {
 public:
  /// `Callback::to<&Type::function>(object)`
  template <auto kFunction, typename Object>
  [[nodiscard]] static constexpr Callback to(Object& object) {
    return Callback{&object, [](void* target) { (static_cast<Object*>(target)->*kFunction)(); }};
  }

  void operator()() const { call_(object_); }

 private:
  constexpr Callback(void* object, void (*call)(void*)) : object_{object}, call_{call} {}

  void* object_;
  void (*call_)(void*);
};

}  // namespace dseg::core
