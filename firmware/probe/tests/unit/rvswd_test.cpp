#include "debug/rvswd.hpp"

#include <array>
#include <chrono>
#include <optional>
#include <string>
#include <string_view>

#include "simulator/failure.hpp"
#include "simulator/register_file.hpp"
#include "simulator/running_probe.hpp"

#include <doctest/doctest.h>

using namespace dseg;
using namespace std::chrono_literals;
using debug::Rvswd;
using simulator::RegisterFile;
using simulator::RunningProbe;

namespace {

constexpr std::array kClocks{36'000'000U, 1'000'000U, 281'250U, 100'000U, 1'000U};

constexpr std::array kValues{0x0000'0000U, 0xFFFF'FFFFU, 0x0000'0001U,
                             0x8000'0000U, 0xDEAD'BEEFU, 0x5555'5554U};

/// Moves the lines of a target by hand, one frame at a time.
class Hand {
 public:
  explicit Hand(simulator::RvswdTarget& target) : target_{target} {}

  /// `bits` has a character for each clock: what the probe drives, or `.` where it lets go.
  void frame(std::string_view bits) {
    move(true, false);
    for (const char bit : bits) {
      move(false, true);
      move(false, bit == '.' ? std::nullopt : std::optional{bit == '1'});
      move(true, probe_);
    }
    move(true, true);
  }

 private:
  void move(bool clock, std::optional<bool> probe) {
    probe_ = probe;
    target_.lines_changed(clock, probe);
  }

  simulator::RvswdTarget& target_;
  std::optional<bool> probe_;
};

const std::string kGoodWrite =
    std::string{
        "0010000"
        "1"
        "0"
        "..."
        "00"} +
    std::string(31, '0') +
    "1"
    "1"
    "..."
    "100";

}  // namespace

TEST_CASE("RVSWD writes arrive at every clock") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    RegisterFile target;
    const RunningProbe probe{&target};
    Rvswd rvswd{hz};
    for (const std::uint32_t value : kValues) {
      rvswd.write(0x10, value);
      rvswd.write(0x7F, value);
      CHECK(target.registers[0x10] == value);
      CHECK(target.registers[0x7F] == value);
    }
    CHECK(target.frames() == 2 * kValues.size());
  }
}

TEST_CASE("RVSWD reads return the target's value at every clock") {
  for (const std::uint32_t hz : kClocks) {
    CAPTURE(hz);
    RegisterFile target;
    RunningProbe probe{&target};
    probe.model.set_round_trip(200ns);
    Rvswd rvswd{hz};
    for (const std::uint32_t value : kValues) {
      target.registers = {{0x11, value}, {0x40, ~value}};
      CHECK(rvswd.read(0x11) == value);
      CHECK(rvswd.read(0x40) == ~value);
    }
    CHECK(target.writes.empty());
  }
}

TEST_CASE("an RVSWD read with the wrong parity is refused") {
  RegisterFile target;
  target.registers[0x11] = 0x0040'0382;
  const RunningProbe probe{&target};
  Rvswd rvswd{1'000'000};
  target.corrupt_next_read();
  CHECK(rvswd.read(0x11) == std::nullopt);
  CHECK(rvswd.read(0x11) == 0x0040'0382);
}

TEST_CASE("an RVSWD read without a target is refused") {
  const RunningProbe probe;
  Rvswd rvswd{1'000'000};
  CHECK(rvswd.read(0x11) == std::nullopt);
}

TEST_CASE("RVSWD never clocks faster than it was asked to, or than the chips can take") {
  for (const auto& [asked, limit] :
       {std::pair{36'000'000U, 1'600'000U}, {500'000U, 500'000U}, {20'000U, 20'000U}}) {
    CAPTURE(asked);
    RegisterFile target;
    const RunningProbe probe{&target};
    Rvswd rvswd{1'000};
    CHECK(rvswd.set_clock(asked) <= limit);
    const std::uint64_t start = probe.model.now();
    rvswd.write(0x04, 0x1234'5678);
    constexpr std::uint64_t kClocksPerFrame = 53;
    const std::uint64_t cycles = probe.model.now() - start;
    CHECK(cycles >= kClocksPerFrame * chip::ClockTree::kHclkHz / limit);
    CHECK(cycles <= 3 * kClocksPerFrame * chip::ClockTree::kHclkHz / limit);
  }
}

TEST_CASE("an RVSWD session begins and ends without a frame, and lets go of the target") {
  RegisterFile target;
  const RunningProbe probe{&target};
  {
    const Rvswd rvswd{1'000'000};
    CHECK(probe.model.drives_target());
  }
  CHECK_FALSE(probe.model.drives_target());
  CHECK(target.frames() == 0);
  CHECK(probe.model.target_clocks() == 0);
}

TEST_CASE("the simulated RVSWD target notices a wrong frame") {
  RegisterFile target;
  Hand{target}.frame(kGoodWrite);
  CHECK(target.writes == std::vector{RegisterFile::Write{0x10, 1}});

  const auto refuses = [](std::size_t position, char instead) {
    std::string bits = kGoodWrite;
    bits.at(position) = instead;
    RegisterFile other;
    CHECK_THROWS_AS(Hand{other}.frame(bits), simulator::Failure);
    CHECK(other.writes.empty());
  };
  SUBCASE("the header's parity") { refuses(8, '1'); }
  SUBCASE("driven padding") { refuses(10, '1'); }
  SUBCASE("a value nobody drives") { refuses(20, '.'); }
  SUBCASE("the first fixed bits") { refuses(13, '1'); }
  SUBCASE("the value's parity") { refuses(46, '0'); }
  SUBCASE("the last fixed bits") { refuses(51, '1'); }
  SUBCASE("a clock too few") {
    RegisterFile other;
    CHECK_THROWS_AS(Hand{other}.frame(std::string_view{kGoodWrite}.substr(0, 50)),
                    simulator::Failure);
  }
}
