"""One tokenizer for both tools: OpenAI's o200k_base through tiktoken (offline once cached).

Claude's tokenizer is not public; o200k_base is a published, reproducible stand-in. Ratios between the two
tools are what matter, and both sides are counted with the same encoder.
"""
import tiktoken

ENCODING = "o200k_base"
_enc = tiktoken.get_encoding(ENCODING)


def count(text):
    if text is None:
        return 0
    return len(_enc.encode(text, disallowed_special=()))
