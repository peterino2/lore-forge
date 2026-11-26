#include "json.hpp"

#include <cstdio>
#include <cstdlib>

namespace json {

static const Value kNull;
static const std::string kEmpty;

const std::string &Value::str() const {
    return type_ == Type::String ? string_ : kEmpty;
}

const Value &Value::operator[](std::string_view key) const {
    if (type_ == Type::Object)
        for (const auto &member : object_)
            if (member.first == key)
                return member.second;
    return kNull;
}

const Value &Value::operator[](size_t index) const {
    return type_ == Type::Array && index < array_.size() ? array_[index] : kNull;
}

bool Value::has(std::string_view key) const {
    if (type_ == Type::Object)
        for (const auto &member : object_)
            if (member.first == key)
                return true;
    return false;
}

class Parser {
  public:
    explicit Parser(std::string_view text) : text_(text) {}

    bool Document(Value &out, std::string *error) {
        bool ok = Parse(out, 0);
        if (ok) {
            Space();
            if (pos_ != text_.size())
                ok = Fail("trailing characters");
        }
        if (!ok && error)
            *error = error_ + " at byte " + std::to_string(pos_);
        return ok;
    }

  private:
    static constexpr int kMaxDepth = 64;
    std::string_view text_;
    size_t pos_ = 0;
    std::string error_;

    bool Fail(const char *why) {
        if (error_.empty())
            error_ = why;
        return false;
    }

    void Space() {
        while (pos_ < text_.size() &&
               (text_[pos_] == ' ' || text_[pos_] == '\t' || text_[pos_] == '\n' || text_[pos_] == '\r'))
            ++pos_;
    }

    bool Literal(std::string_view word) {
        if (text_.substr(pos_, word.size()) != word)
            return Fail("invalid literal");
        pos_ += word.size();
        return true;
    }

    bool Parse(Value &out, int depth) {
        if (depth > kMaxDepth)
            return Fail("nested too deeply");
        Space();
        if (pos_ >= text_.size())
            return Fail("unexpected end");
        switch (text_[pos_]) {
        case 'n':
            out.type_ = Value::Type::Null;
            return Literal("null");
        case 't':
            out.type_ = Value::Type::Bool;
            out.bool_ = true;
            return Literal("true");
        case 'f':
            out.type_ = Value::Type::Bool;
            out.bool_ = false;
            return Literal("false");
        case '"':
            out.type_ = Value::Type::String;
            return String(out.string_);
        case '[':
            return Array(out, depth);
        case '{':
            return Object(out, depth);
        default:
            return Number(out);
        }
    }

    bool Number(Value &out) {
        size_t start = pos_;
        if (pos_ < text_.size() && text_[pos_] == '-')
            ++pos_;
        while (pos_ < text_.size() && ((text_[pos_] >= '0' && text_[pos_] <= '9') || text_[pos_] == '.' ||
                                       text_[pos_] == 'e' || text_[pos_] == 'E' || text_[pos_] == '+' ||
                                       text_[pos_] == '-'))
            ++pos_;
        if (pos_ == start)
            return Fail("unexpected character");
        std::string digits(text_.substr(start, pos_ - start));
        char *end = nullptr;
        out.number_ = std::strtod(digits.c_str(), &end);
        if (!end || *end != '\0')
            return Fail("invalid number");
        out.type_ = Value::Type::Number;
        return true;
    }

    static void Utf8(std::string &out, unsigned code) {
        if (code < 0x80) {
            out += char(code);
        } else if (code < 0x800) {
            out += char(0xC0 | (code >> 6));
            out += char(0x80 | (code & 0x3F));
        } else if (code < 0x10000) {
            out += char(0xE0 | (code >> 12));
            out += char(0x80 | ((code >> 6) & 0x3F));
            out += char(0x80 | (code & 0x3F));
        } else {
            out += char(0xF0 | (code >> 18));
            out += char(0x80 | ((code >> 12) & 0x3F));
            out += char(0x80 | ((code >> 6) & 0x3F));
            out += char(0x80 | (code & 0x3F));
        }
    }

    bool Hex4(unsigned &out) {
        if (pos_ + 4 > text_.size())
            return Fail("short \\u escape");
        out = 0;
        for (int i = 0; i < 4; ++i) {
            char c = text_[pos_++];
            out <<= 4;
            if (c >= '0' && c <= '9')
                out |= unsigned(c - '0');
            else if (c >= 'a' && c <= 'f')
                out |= unsigned(c - 'a' + 10);
            else if (c >= 'A' && c <= 'F')
                out |= unsigned(c - 'A' + 10);
            else
                return Fail("invalid \\u escape");
        }
        return true;
    }

    bool String(std::string &out) {
        ++pos_; // opening quote
        while (pos_ < text_.size()) {
            char c = text_[pos_++];
            if (c == '"')
                return true;
            if (static_cast<unsigned char>(c) < 0x20)
                return Fail("control character in string");
            if (c != '\\') {
                out += c;
                continue;
            }
            if (pos_ >= text_.size())
                break;
            switch (text_[pos_++]) {
            case '"': out += '"'; break;
            case '\\': out += '\\'; break;
            case '/': out += '/'; break;
            case 'b': out += '\b'; break;
            case 'f': out += '\f'; break;
            case 'n': out += '\n'; break;
            case 'r': out += '\r'; break;
            case 't': out += '\t'; break;
            case 'u': {
                unsigned code;
                if (!Hex4(code))
                    return false;
                if (code >= 0xD800 && code < 0xDC00) {
                    unsigned low;
                    if (text_.substr(pos_, 2) != "\\u")
                        return Fail("lone surrogate");
                    pos_ += 2;
                    if (!Hex4(low) || low < 0xDC00 || low >= 0xE000)
                        return Fail("invalid surrogate pair");
                    code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                } else if (code >= 0xDC00 && code < 0xE000) {
                    return Fail("lone surrogate");
                }
                Utf8(out, code);
                break;
            }
            default:
                return Fail("invalid escape");
            }
        }
        return Fail("unterminated string");
    }

    bool Array(Value &out, int depth) {
        out.type_ = Value::Type::Array;
        ++pos_;
        Space();
        if (pos_ < text_.size() && text_[pos_] == ']') {
            ++pos_;
            return true;
        }
        for (;;) {
            out.array_.emplace_back();
            if (!Parse(out.array_.back(), depth + 1))
                return false;
            Space();
            if (pos_ >= text_.size())
                return Fail("unterminated array");
            char c = text_[pos_++];
            if (c == ']')
                return true;
            if (c != ',')
                return Fail("expected , or ]");
        }
    }

    bool Object(Value &out, int depth) {
        out.type_ = Value::Type::Object;
        ++pos_;
        Space();
        if (pos_ < text_.size() && text_[pos_] == '}') {
            ++pos_;
            return true;
        }
        for (;;) {
            Space();
            if (pos_ >= text_.size() || text_[pos_] != '"')
                return Fail("expected a member name");
            std::string key;
            if (!String(key))
                return false;
            Space();
            if (pos_ >= text_.size() || text_[pos_++] != ':')
                return Fail("expected :");
            out.object_.emplace_back(std::move(key), Value());
            if (!Parse(out.object_.back().second, depth + 1))
                return false;
            Space();
            if (pos_ >= text_.size())
                return Fail("unterminated object");
            char c = text_[pos_++];
            if (c == '}')
                return true;
            if (c != ',')
                return Fail("expected , or }");
        }
    }
};

bool Parse(std::string_view text, Value &out, std::string *error) {
    out = Value();
    return Parser(text).Document(out, error);
}

std::string Quote(std::string_view text) {
    std::string out = "\"";
    for (char c : text) {
        switch (c) {
        case '"': out += "\\\""; break;
        case '\\': out += "\\\\"; break;
        case '\n': out += "\\n"; break;
        case '\r': out += "\\r"; break;
        case '\t': out += "\\t"; break;
        default:
            if (static_cast<unsigned char>(c) < 0x20) {
                char escape[8];
                std::snprintf(escape, sizeof escape, "\\u%04x", unsigned(static_cast<unsigned char>(c)));
                out += escape;
            } else {
                out += c;
            }
        }
    }
    out += '"';
    return out;
}

} // namespace json
