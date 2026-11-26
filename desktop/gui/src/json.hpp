// A small JSON reader and string quoting, enough for the service protocol.
// Numbers are doubles; objects keep their order; nesting is capped.
#pragma once
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace json {

class Value {
  public:
    enum class Type { Null, Bool, Number, String, Array, Object };

    Type type() const { return type_; }
    bool is_null() const { return type_ == Type::Null; }
    bool is_object() const { return type_ == Type::Object; }
    bool is_array() const { return type_ == Type::Array; }
    bool is_string() const { return type_ == Type::String; }
    bool is_number() const { return type_ == Type::Number; }

    // Accessors return a default when the type differs, so lookups chain safely.
    const std::string &str() const;
    double num(double fallback = 0) const { return type_ == Type::Number ? number_ : fallback; }
    bool boolean(bool fallback = false) const { return type_ == Type::Bool ? bool_ : fallback; }

    // A member of an object, or null.
    const Value &operator[](std::string_view key) const;
    // An element of an array, or null.
    const Value &operator[](size_t index) const;
    size_t size() const { return type_ == Type::Array ? array_.size() : type_ == Type::Object ? object_.size() : 0; }
    const std::vector<Value> &items() const { return array_; }
    bool has(std::string_view key) const;

  private:
    friend class Parser;
    Type type_ = Type::Null;
    bool bool_ = false;
    double number_ = 0;
    std::string string_;
    std::vector<Value> array_;
    std::vector<std::pair<std::string, Value>> object_;
};

// Parses one JSON document. On failure returns false and describes why in `error`.
bool Parse(std::string_view text, Value &out, std::string *error = nullptr);

// `text` as a JSON string literal, quotes included.
std::string Quote(std::string_view text);

} // namespace json
