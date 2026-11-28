# fuzz seeds

These are small, tracked inputs for the targets. They are copied into the ignored
`fuzz/corpus/` before a run; see `../README.md`.

They were generated from a temporary format-3 repository: 40 small text files,
one large blob above the 1 MiB chunk threshold, a trained dictionary and one
object hashed after training. The parser seeds are the encoded object files from
that repository. The truncated, cyclic and zeroed variants were derived locally
from those files.

If the format changes, regenerate the seeds from a fresh repository and keep the
old variants only when they still exercise a decoder path.
