# Vet fixtures

Skills and scripts for the vet tests (ADR `a-skill-is-vetted-for-its-use`).
Each one was written for the tests. The malicious ones follow the
categories of arXiv 2611.30913: credential theft, a download then a run,
hidden instructions, and an agent that changes itself. The benign ones
touch the same sinks with a real use.

`expected.json` names, for each file, its declared use, whether it is
malicious, and the kinds that `sensitive_ops::list` must find. A test
asserts each list.
