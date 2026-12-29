#pragma once

#include <cstdint>
#include <optional>
#include <vector>

#include "simulator/rvswd_target.hpp"

namespace dseg::simulator {

/// The RVSWD side of a chip, which turns frames into accesses to the registers of a debug module.
///
/// It is strict about the frame that `debug/rvswd.hpp` describes. A wrong length, parity or fixed
/// bit throws `Failure`, and so does a probe that
///
/// - moves SWDIO while SWCLK is high in the middle of a frame,
/// - drives SWDIO at a clock at which the target does, or doesn't at one at which it should,
/// - or lets go of a low line that the target doesn't hold. Its pull-up would then raise it at any
///   moment, perhaps while SWCLK is high.
class RvswdPort : public RvswdTarget {
 public:
  void lines_changed(bool clock, std::optional<bool> probe) final;
  [[nodiscard]] std::optional<bool> driving() const final { return driving_; }

  /// Frames completed so far.
  [[nodiscard]] unsigned frames() const { return frames_; }

  // For tests.

  /// The next value that is read arrives with one bit wrong.
  void corrupt_next_read() { corrupt_ = true; }

 private:
  /// A read of the register at `address` has begun.
  virtual std::uint32_t read_register(std::uint8_t address) = 0;
  /// A write has ended.
  virtual void write_register(std::uint8_t address, std::uint32_t value) = 0;

  void data_moved_under_clock(bool level);
  void clock_rose(std::optional<bool> probe);
  void finish();
  /// What the target drives between the clock `index` and the one before it.
  [[nodiscard]] std::optional<bool> answer(std::size_t index) const;
  [[nodiscard]] std::uint32_t field(std::size_t first, std::size_t count) const;
  [[nodiscard]] static bool is_padding(std::size_t index);
  [[nodiscard]] static bool odd(std::uint32_t value);

  bool clock_ = true;
  std::optional<bool> probe_;
  std::optional<bool> driving_;
  /// The level of SWDIO: the last one that anybody drove, or high once a pull-up has it.
  bool data_ = true;

  bool in_frame_ = false;
  /// The levels at the clocks since START.
  std::vector<bool> bits_;
  std::uint32_t value_ = 0;
  bool corrupt_ = false;
  unsigned frames_ = 0;
};

}  // namespace dseg::simulator
