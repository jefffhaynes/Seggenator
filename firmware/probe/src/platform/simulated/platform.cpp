#include "platform.hpp"

#include <stdexcept>

namespace dseg::platform {

constinit thread_local Machine* InstalledMachine::current_ = nullptr;
constinit thread_local bool Cpu::masked_ = false;

Machine& InstalledMachine::current() {
  if (current_ == nullptr) {
    throw std::logic_error{"firmware code touched the hardware with no simulated chip installed"};
  }
  return *current_;
}

}  // namespace dseg::platform
