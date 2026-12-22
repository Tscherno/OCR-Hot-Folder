# Models and word lists

ONNX models that run inside the program, without any other software. Source: [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR),
ONNX versions from [monkt/paddleocr-onnx](https://huggingface.co/monkt/paddleocr-onnx). Licence: [Apache 2.0](LICENSE-Apache-2.0.txt).

| File | Purpose |
|---|---|
| `det_v3.onnx` | Finds text, fast (PP-OCRv3 mobile) |
| `det_v5.onnx` | Finds text, accurate (PP-OCRv5 server) |
| `latin_rec.onnx`, `latin_dict.txt` | Reads Latin script with accents (PP-OCRv5 latin) |
| `docori_PP-LCNet_x1_0_doc_ori.onnx` | Which way up a page is |
| `uvdoc.onnx` | Flattens photographed and curved pages (UVDoc) |
| `dict/*.txt` | Word lists from [FrequencyWords](https://github.com/hermitdave/FrequencyWords) by Hermit Dave, shortened. Licence: [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), see below |

The word lists in `dict` stay under CC BY-SA 4.0, also in their shortened form. The licence of this project does not
cover them. `dict/LICENSE-FrequencyWords.txt` belongs to the program code of FrequencyWords.

**Change to the originals:** in `det_v3`, `det_v5` and `latin_rec` all weights below 1e-20 are set to zero. Training leaves
millions of them (37 % of `det_v5`). They do not matter for the result, but x86 processors calculate many times slower
with such small numbers. After replacing a model run:

```bash
python tests/flush_models.py models/det_v5.onnx
```
