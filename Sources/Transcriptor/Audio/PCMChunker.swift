import Foundation

// 640 samples = 40 ms at 16 kHz.
struct PCMChunker {
    static let size = 640

    private var buffer = [Int16](repeating: 0, count: size)
    private var count = 0
    private var energy = 0.0

    mutating func feed(_ samples: UnsafeBufferPointer<Float>) -> [(pcm: Data, rms: Float)] {
        var chunks: [(pcm: Data, rms: Float)] = []
        for sample in samples {
            let clamped = max(-1, min(1, sample))
            energy += Double(clamped * clamped)
            buffer[count] = Int16((clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff).rounded(.towardZero))
            count += 1
            if count == Self.size {
                chunks.append(emit())
            }
        }
        return chunks
    }

    mutating func flush() -> (pcm: Data, rms: Float)? {
        guard count > 0 else { return nil }
        return emit()
    }

    private mutating func emit() -> (pcm: Data, rms: Float) {
        let pcm = buffer.withUnsafeBytes { Data($0.prefix(count * 2)) }
        let rms = Float((energy / Double(count)).squareRoot())
        count = 0
        energy = 0
        return (pcm, rms)
    }
}
