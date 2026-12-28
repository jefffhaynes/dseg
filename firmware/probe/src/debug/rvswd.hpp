/// RVSWD, the two-wire debug port of WCH's RISC-V chips. It has SWD's wires, and nothing else in
/// common with it.
///
/// WCH doesn't publish it. This is the short frame that `firmware/pi-funprog` speaks to a CH32V305.
/// A frame reads or writes one register of the chip's debug module, with every field highest bit
/// first:
///
/// | Clocks | From      | What                                                  |
/// |--------|-----------|-------------------------------------------------------|
/// |        | the probe | START: SWDIO falls while SWCLK is high                |
/// | 7      | the probe | the register's address                                |
/// | 1      | the probe | 1 to write                                            |
/// | 1      | the probe | even parity over those 8                              |
/// | 3      | nobody    | padding                                               |
/// | 2      | the probe | 0, 0                                                  |
/// | 32     | either    | the value: from the target if this is a read          |
/// | 1      | either    | even parity over the value                            |
/// | 3      | nobody    | padding                                               |
/// | 2      | the probe | 1, 0                                                  |
/// | 1      | the probe | 0, and STOP: SWDIO rises while SWCLK is high          |
///
/// The target takes a bit when SWCLK rises. If SWDIO moves while SWCLK is high, that is another
/// START or STOP, so the probe only touches the line while SWCLK is low. Letting go of it isn't
/// enough for the padding: the pull-ups would take microseconds to bring a low line up, through
/// clocks that are high. The probe drives the line high before it lets go.
///
/// All of it is bit-banged. The chips take 1.6 MHz at most, which an SPI would not make faster.

#pragma once

#include <cstdint>
#include <optional>

#include "board/board.hpp"
#include "chip/clock_tree.hpp"
#include "debug/wire_clock.hpp"

namespace dseg::debug {

/// A running RVSWD session. Creating one takes the target's debug lines, destroying it gives them
/// back.
class Rvswd {
 public:
  explicit Rvswd(std::uint32_t hz);
  ~Rvswd() = default;
  Rvswd(const Rvswd&) = delete;
  Rvswd& operator=(const Rvswd&) = delete;

  /// Picks the fastest clock at or below `hz` that the chips can take, and returns it.
  std::uint32_t set_clock(std::uint32_t hz);

  /// Reads the register at `address`, which has 7 bits. Nothing if the parity is wrong, which it
  /// also is without a target: the line then stays high.
  [[nodiscard]] std::optional<std::uint32_t> read(std::uint8_t address);

  /// Writes the register at `address`. The target doesn't say whether it got it.
  void write(std::uint8_t address, std::uint32_t value);

 private:
  static constexpr WireClock::Source kSource{chip::ClockTree::kPclk2Hz};

  [[nodiscard]] static WireClock clock_for(std::uint32_t hz);

  // The parts of a frame, each starting and ending with SWCLK high.
  void begin(std::uint8_t address, bool write);
  void pad();
  void end();

  /// Sends the lowest `count` bits of `bits`.
  void send(std::uint32_t bits, unsigned count);
  [[nodiscard]] std::uint32_t receive(unsigned count);

  void drive(bool level);
  void release();

  void wait_half() const;
  void wait_quarter() const;

  board::TargetDrive drive_;
  WireClock clock_;
};

}  // namespace dseg::debug
