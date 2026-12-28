#pragma once

#include <cstdint>

#include "core/byte_io.hpp"
#include "debug/dap_outcome.hpp"
#include "debug/session.hpp"

namespace dseg::debug {

/// The probe's own CMSIS-DAP commands for RVSWD, which the standard doesn't know.
///
/// | Command | Request                       | Answer                                             |
/// |---------|-------------------------------|----------------------------------------------------|
/// | `0x85`  | nothing                       | status                                             |
/// | `0x86`  | a count, then that many       | how many accesses completed, the acknowledge of    |
/// |         | accesses                      | the last one tried, then the values read, 32 bits  |
/// |         |                               | each                                               |
///
/// `0x85` starts a session, as `DAP_Connect` does for the other wires. `DAP_SWJ_Clock` sets its
/// clock, and `DAP_Disconnect` ends it.
///
/// An access of `0x86` is one byte: the address of a register of the debug module, with bit 7 set
/// for a write. A write has its 32-bit value after that. The first access that fails is the last
/// one tried. The acknowledge is one of `Ack`: `Ok`, `ParityError`, or `NoResponse` without a
/// session.
class RvswdCommands {
 public:
  /// `session` has to outlive this object.
  explicit RvswdCommands(Session& session) : session_{session} {}

  /// Runs the command `id`, whose byte has been taken off `request` and put into `response`.
  [[nodiscard]] DapOutcome run(std::uint8_t id, core::ByteReader& request,
                               core::ByteWriter& response);

 private:
  enum class Command : std::uint8_t { Connect = 0x85, Transfer = 0x86 };

  [[nodiscard]] DapOutcome transfer(core::ByteReader& request, core::ByteWriter& response);

  Session& session_;
};

}  // namespace dseg::debug
