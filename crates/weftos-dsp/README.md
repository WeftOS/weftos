# weftos-dsp

`no_std` DSP kernels for WeftOS nodes. No dependencies, no allocation, no `unsafe`.

Currently: the Goertzel family (`Goertzel`, `GoertzelBank`, `GoertzelQ15`,
`SlidingGoertzel`). See the crate docs for the precision envelope and the
Goertzel-or-FFT break-even.

The default `std` feature adds the `new(freq, fs)` constructors and
`std::error::Error`. Without it, build detectors from precomputed
coefficients with the `from_*` constructors.
