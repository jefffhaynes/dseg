#include "debug/rvswd.hpp"

#include <algorithm>

#include "board/pins.hpp"
#include "debug/swd.hpp"
#include "platform.hpp"

namespace dseg::debug {
namespace {

using board::Board;
using board::kDataOut;
using board::kSwdClock;
using board::kSwdDataIn;
using board::kSwdDataOut;
using chip::PinBank;
using chip::PinMode;
using platform::Cpu;

// Port A's lower half while the probe drives SWDIO, and while it doesn't.
constexpr PinBank kOut = Board::kPortALowIdle.with(kSwdClock, PinMode::Output)
                             .with(kSwdDataIn, PinMode::Floating)
                             .with(kSwdDataOut, PinMode::Output);
constexpr PinBank kIn = kOut.with(kSwdDataOut, PinMode::PullUp);

constexpr std::uint32_t kMaxHz = 1'600'000;

/// The rest between two frames. Other programmers have found 2 us to be too short at times.
constexpr std::uint32_t kRest = WireClock::spins(chip::ClockTree::kHclkHz / 1'000'000 * 4);

constexpr unsigned kValueLength = 32;

}  // namespace

Rvswd::Rvswd(std::uint32_t hz) : clock_{clock_for(hz)} {
  kSwdClock.set_high();
  drive(true);
  Cpu::spin(kRest);
}

std::uint32_t Rvswd::set_clock(std::uint32_t hz) {
  clock_ = clock_for(hz);
  return clock_.hz();
}

WireClock Rvswd::clock_for(std::uint32_t hz) { return WireClock{kSource, std::min(hz, kMaxHz)}; }

std::optional<std::uint32_t> Rvswd::read(std::uint8_t address) {
  begin(address, false);
  const std::uint32_t value = receive(kValueLength);
  const bool parity = receive(1) != 0;
  end();
  if (parity != Swd::parity(value)) {
    return std::nullopt;
  }
  return value;
}

void Rvswd::write(std::uint8_t address, std::uint32_t value) {
  begin(address, true);
  send(value, kValueLength);
  send(Swd::parity(value) ? 1 : 0, 1);
  end();
}

void Rvswd::begin(std::uint8_t address, bool write) {
  constexpr unsigned kHeaderLength = 8;
  const std::uint32_t header = (std::uint32_t{address} << 1) | (write ? 1U : 0U);
  kSwdDataOut.set_low();
  wait_half();
  send(header, kHeaderLength);
  send(Swd::parity(header) ? 1 : 0, 1);
  pad();
  send(0b00, 2);
}

void Rvswd::pad() {
  constexpr unsigned kClocks = 3;
  kSwdClock.set_low();
  wait_quarter();
  drive(true);
  wait_quarter();
  release();
  kSwdClock.set_high();
  wait_half();
  static_cast<void>(receive(kClocks - 1));
}

void Rvswd::end() {
  pad();
  send(0b100, 3);
  kSwdDataOut.set_high();
  Cpu::spin(kRest);
}

void Rvswd::send(std::uint32_t bits, unsigned count) {
  while (count > 0) {
    --count;
    kSwdClock.set_low();
    wait_quarter();
    drive(((bits >> count) & 1) != 0);
    wait_quarter();
    kSwdClock.set_high();
    wait_half();
  }
}

std::uint32_t Rvswd::receive(unsigned count) {
  std::uint32_t bits = 0;
  for (; count > 0; --count) {
    kSwdClock.set_low();
    // At once, because the target may have been driving the line since SWCLK rose.
    release();
    wait_half();
    bits = (bits << 1) | (kSwdDataIn.is_high() ? 1U : 0U);
    kSwdClock.set_high();
    wait_half();
  }
  return bits;
}

void Rvswd::drive(bool level) {
  // For the moment between the last two writes the pin and U5 both drive the net. R4 limits
  // that to a few milliamps.
  kSwdDataOut.set(level);
  kOut.apply();
  kDataOut.set_high();
}

void Rvswd::release() {
  kIn.apply();
  kDataOut.set_low();
}

void Rvswd::wait_half() const { Cpu::spin(clock_.half_period()); }

void Rvswd::wait_quarter() const { Cpu::spin(clock_.half_period() / 2); }

}  // namespace dseg::debug
