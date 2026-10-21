# gopls v0.23.0 attribution engineering review

Reviewed 2026-10-18 by Main with independent GENERALIST delta review.
Selection SHA-256: 5cb724002a0d143f0e905c608e9088b7539bfeec5ac3a7928ccb0265adcb8461
Candidate SHA-256: a9e0a305715bbdcde608c3d7552be2298f7c33b793d96525cb300fed89dfb889

43 dependency modules; all 101 attribution entries preserved, including
root/nested license, NOTICE, PATENTS and Go 1.26.5 runtime/toolchain notices.
Full module graph (including test-only modules) and toolchain-vendored notices
are conservatively overincluded. Conditional boringcrypto terms and test-only
notices are informational for this CGO_ENABLED=0 build. Go PATENTS grants are
retained verbatim alongside BSD licenses. Documentation/artwork CC notices are
retained without claiming they apply to executable code.

The go-sdk transition license is not reduced to plain Apache-2.0. yaml.v3
includes its split-license text AND NOTICE. The exact qt v1.102.0 upstream
LICENSE returned HTTP 200 and matches MIT/Canonical; no anomaly remains.
The root gopls LICENSE is copied byte-for-byte from the checksum-verified ZIP.
Upstream internal/licenses/licenses.go remains embedded in the executable;
its dependency notices are also represented by the verified module graph.

Two clean builds matched per target before review. Admission rechecks both
clean builds and exact notice equality. This is repository artifact admission
review, not legal advice or authorization to publish release binaries.
