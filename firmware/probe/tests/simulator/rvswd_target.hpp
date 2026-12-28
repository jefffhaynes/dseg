#pragma once

#include <optional>

#include "simulator/target.hpp"

namespace dseg::simulator {

/// A target that speaks RVSWD, seen at the pins. What SWDIO does between two clocks counts there,
/// so the target hears of every change.
class RvswdTarget : public Target {
 public:
  /// SWCLK is at `clock` now, and the probe drives SWDIO to `probe`, or doesn't drive it.
  virtual void lines_changed(bool clock, std::optional<bool> probe) = 0;

  /// The level the target drives SWDIO to, if it drives it.
  [[nodiscard]] virtual std::optional<bool> driving() const = 0;
};

}  // namespace dseg::simulator
