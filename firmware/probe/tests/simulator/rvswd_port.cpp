#include "simulator/rvswd_port.hpp"

#include <bit>
#include <format>
#include <utility>

#include "simulator/failure.hpp"

namespace dseg::simulator {
namespace {

// Where the fields of a frame begin, in clocks.
constexpr std::size_t kWrite = 7;
constexpr std::size_t kHeaderParity = 8;
constexpr std::size_t kFirstPadding = 9;
constexpr std::size_t kZeros = 12;
constexpr std::size_t kValue = 14;
constexpr std::size_t kValueParity = 46;
constexpr std::size_t kSecondPadding = 47;
constexpr std::size_t kEnding = 50;
constexpr std::size_t kLength = 53;

constexpr unsigned kValueBits = 32;

}  // namespace

void RvswdPort::lines_changed(bool clock, std::optional<bool> probe) {
  if (probe_ && !probe && !data_ && !driving_) {
    throw Failure{"the probe let go of SWDIO while it was low, and only a pull-up to raise it"};
  }
  const bool level = probe.value_or(driving_.value_or(true));
  const bool moved_under_clock = clock_ && clock && level != data_ && probe;
  if (in_frame_ && clock_ && clock && probe != probe_ && !moved_under_clock) {
    throw Failure{"the probe took or let go of SWDIO while SWCLK was high"};
  }
  const bool rose = clock && !clock_;
  if (rose && (probe != probe_ || level != data_) && in_frame_) {
    throw Failure{"SWDIO moved together with SWCLK"};
  }
  clock_ = clock;
  probe_ = probe;
  data_ = level;
  if (moved_under_clock) {
    data_moved_under_clock(level);
  } else if (rose && in_frame_) {
    clock_rose(probe);
  }
}

void RvswdPort::data_moved_under_clock(bool level) {
  if (!in_frame_) {
    // A rise is the probe taking the line up to where it rests.
    in_frame_ = !level;
    bits_.clear();
    return;
  }
  if (!level || bits_.size() != kLength) {
    throw Failure{std::format("a {} in the middle of an RVSWD frame, after {} clocks",
                              level ? "STOP" : "START", bits_.size())};
  }
  in_frame_ = false;
  finish();
}

void RvswdPort::clock_rose(std::optional<bool> probe) {
  const std::size_t index = bits_.size();
  if (index == kLength) {
    throw Failure{"an RVSWD frame went on after its last clock"};
  }
  if (probe && driving_) {
    throw Failure{"the probe and the target drove SWDIO at the same time"};
  }
  const bool released = is_padding(index) || driving_;
  if (probe.has_value() == released) {
    throw Failure{std::format("the probe {} SWDIO at clock {} of an RVSWD frame",
                              probe ? "drove" : "didn't drive", index)};
  }
  bits_.push_back(data_);
  if (index == kWrite && !data_) {
    value_ = read_register(static_cast<std::uint8_t>(field(0, kWrite)));
  }
  driving_ = answer(index + 1);
  if (driving_) {
    // Its next bit comes while SWCLK is still high.
    data_ = probe.value_or(*driving_);
  } else if (!probe) {
    data_ = true;
  }
}

std::optional<bool> RvswdPort::answer(std::size_t index) const {
  if (index <= kWrite || bits_[kWrite] || index < kValue || index > kValueParity) {
    return std::nullopt;
  }
  if (index == kValueParity) {
    return odd(value_) != corrupt_;
  }
  return ((value_ >> (kValueBits - 1 - (index - kValue))) & 1) != 0;
}

void RvswdPort::finish() {
  if (odd(field(0, kHeaderParity)) != bits_[kHeaderParity]) {
    throw Failure{"an RVSWD frame's header has the wrong parity"};
  }
  if (field(kZeros, 2) != 0b00 || field(kEnding, 3) != 0b100) {
    throw Failure{"a fixed bit of an RVSWD frame was wrong"};
  }
  if (bits_[kWrite]) {
    const std::uint32_t value = field(kValue, kValueBits);
    if (odd(value) != bits_[kValueParity]) {
      throw Failure{"an RVSWD frame's value has the wrong parity"};
    }
    write_register(static_cast<std::uint8_t>(field(0, kWrite)), value);
  } else {
    corrupt_ = false;
  }
  ++frames_;
}

bool RvswdPort::is_padding(std::size_t index) {
  return (index >= kFirstPadding && index < kZeros) || (index >= kSecondPadding && index < kEnding);
}

bool RvswdPort::odd(std::uint32_t value) { return std::popcount(value) % 2 == 1; }

std::uint32_t RvswdPort::field(std::size_t first, std::size_t count) const {
  std::uint32_t value = 0;
  for (std::size_t index = first; index < first + count; ++index) {
    value = (value << 1) | (bits_.at(index) ? 1U : 0U);
  }
  return value;
}

}  // namespace dseg::simulator
