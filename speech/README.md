# barry-speech

The offline speech program that Barry Harness starts for dictation. It is built on [TinyASR](https://github.com/dkaraush/tinyasr) and runs as a separate process.

```powershell
barry-speech.exe --models models --packs tr-az,en-ru-uk --language auto --input speech.wav --output speech.txt
```

| Option | Meaning |
|---|---|
| `--models` | Folder with the downloaded `.gz` model files |
| `--packs` | Installed language packs, separated by commas |
| `--language` | A language code, `auto` to choose among the given packs, or `any` to exit with code 3 when the spoken language has no pack |
| `--input`, `--output` | WAV recording to read and text file to write |
| `--threads`, `--beam` | Both default to 4 |
| `--hints` | Names and terms to favour, separated by commas |

`models.json` lists every model file with its size and SHA-256, and the pack used for each language. Barry Harness downloads and verifies the packs with it.

## Development

Run these in this folder. `run.bat` in the repository root builds the program and places it beside the app.

```powershell
python tools/update.py fetch tr-az en-ru-uk
cargo test --release -- --include-ignored
```

## Updates

The daily TinyASR update workflow compares `vendor/tinyasr` and `models.json` with TinyASR. It follows version tags once TinyASR has them and its main branch until then. A change is tested, pushed to a branch and reported in an issue with a link that opens the pull request. The issue says when the checks failed and manual changes are needed. Run `python tools/update.py update` to do the same locally.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE). TinyASR itself, in `vendor/tinyasr`, is under the [Apache License 2.0](vendor/tinyasr/LICENSE). This applies to the `speech` folder and the `barry-speech` program; the rest of Barry Harness is MIT. The recordings in `tests/clips` are from [FLEURS](https://huggingface.co/datasets/google/fleurs) by Google, CC BY 4.0, converted to 16-bit WAV.
