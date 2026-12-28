#include "debug/rvswd_commands.hpp"

#include <utility>

namespace dseg::debug {
namespace {

using core::ByteReader;
using core::ByteWriter;

/// The first byte of an access.
class ModuleRegister {
 public:
  explicit constexpr ModuleRegister(std::uint8_t bits) : bits_{bits} {}

  [[nodiscard]] constexpr std::uint8_t address() const { return bits_ & 0x7F; }
  [[nodiscard]] constexpr bool written() const { return (bits_ & 0x80) != 0; }

 private:
  std::uint8_t bits_;
};

}  // namespace

DapOutcome RvswdCommands::run(std::uint8_t id, ByteReader& request, ByteWriter& response) {
  switch (Command{id}) {
    case Command::Connect:
      session_.connect(Wire::Rvswd);
      return DapOutcome::Ok;
    case Command::Transfer:
      return transfer(request, response);
  }
  return DapOutcome::Unknown;
}

DapOutcome RvswdCommands::transfer(ByteReader& request, ByteWriter& response) {
  const std::uint8_t count = request.u8();

  // Look ahead: the whole request has to be there, and every value read has to fit in the
  // answer, before anything reaches the target.
  ByteReader ahead{request};
  std::size_t reads = 0;
  for (unsigned index = 0; index < count; ++index) {
    if (ModuleRegister{ahead.u8()}.written()) {
      ahead.u32();
    } else {
      ++reads;
    }
  }
  if (!ahead.ok()) {
    return DapOutcome::Truncated;
  }
  ByteWriter status{response.reserve(2)};
  if (response.space() < 4 * reads) {
    request = ahead;
    status.u8(0);
    status.u8(std::to_underlying(DapStatus::Error));
    return DapOutcome::Answered;
  }

  std::uint8_t completed = 0;
  Ack ack = Ack::Ok;
  while (completed < count) {
    const ModuleRegister target{request.u8()};
    if (target.written()) {
      ack = session_.write_module(target.address(), request.u32());
    } else {
      const Answer answer = session_.read_module(target.address());
      ack = answer.ack;
      if (ack == Ack::Ok) {
        response.u32(answer.value);
      }
    }
    if (ack != Ack::Ok) {
      break;
    }
    ++completed;
  }
  request = ahead;
  status.u8(completed);
  status.u8(std::to_underlying(ack));
  return DapOutcome::Answered;
}

}  // namespace dseg::debug
