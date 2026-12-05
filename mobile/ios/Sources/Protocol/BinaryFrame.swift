import Foundation

/// Wire format shared with `crates/kumu-protocol`:
/// `[kind: UInt8][paneId: UInt64 big-endian][payload...]`
public enum BinaryFrameKind: UInt8, Sendable, Equatable {
    case snapshot = 0x01
    case output = 0x02
    case input = 0x03
}

public struct BinaryFrame: Sendable, Equatable {
    public static let headerLength = 9

    public let kind: BinaryFrameKind
    public let paneId: UInt64
    public let payload: Data

    public init(kind: BinaryFrameKind, paneId: UInt64, payload: Data) {
        self.kind = kind
        self.paneId = paneId
        self.payload = payload
    }

    public func encode() -> Data {
        var data = Data(capacity: Self.headerLength + payload.count)
        data.append(kind.rawValue)
        var bigEndianId = paneId.bigEndian
        withUnsafeBytes(of: &bigEndianId) { data.append(contentsOf: $0) }
        data.append(payload)
        return data
    }

    public static func decode(_ data: Data) -> BinaryFrame? {
        guard data.count >= headerLength else { return nil }
        guard let kind = BinaryFrameKind(rawValue: data[data.startIndex]) else { return nil }
        let idStart = data.index(after: data.startIndex)
        let idEnd = data.index(idStart, offsetBy: 8)
        var rawId: UInt64 = 0
        _ = withUnsafeMutableBytes(of: &rawId) { dest in
            data.copyBytes(to: dest, from: idStart..<idEnd)
        }
        let paneId = UInt64(bigEndian: rawId)
        let payload = data.subdata(in: idEnd..<data.endIndex)
        return BinaryFrame(kind: kind, paneId: paneId, payload: payload)
    }
}
