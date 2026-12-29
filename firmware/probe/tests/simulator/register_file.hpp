#pragma once

#include <cstdint>
#include <map>
#include <utility>
#include <vector>

#include "simulator/rvswd_port.hpp"

namespace dseg::simulator {

/// An RVSWD target whose registers keep what is written to them.
class RegisterFile final : public RvswdPort {
 public:
  using Write = std::pair<std::uint8_t, std::uint32_t>;

  std::map<std::uint8_t, std::uint32_t> registers;
  std::vector<Write> writes;

 private:
  std::uint32_t read_register(std::uint8_t address) override { return registers[address]; }

  void write_register(std::uint8_t address, std::uint32_t value) override {
    registers[address] = value;
    writes.emplace_back(address, value);
  }
};

}  // namespace dseg::simulator
