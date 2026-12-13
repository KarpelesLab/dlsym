// A C++ library exercising what dlsym-gen binds from C++ headers.
#pragma once

#include <stdint.h>

#ifdef _WIN32
#define CPP_API __declspec(dllexport)
#else
#define CPP_API __attribute__((visibility("default")))
#endif

namespace geo {

/** A trivially copyable struct: passed by value. */
struct point {
    int32_t x, y;
};

// Only the declarations mention these concrete specializations. The
// generator must instantiate the field types and determine their layouts.
template<class T> struct Pair { T x, y; };
CPP_API Pair<int> swap_pair(Pair<int> p) noexcept;

#if !defined(_WIN32) && (defined(__x86_64__) || defined(__aarch64__))
template<class T> struct Value {
    T data;
    explicit Value(T x) : data(x) {}
};
CPP_API Value<double> doubled(Value<double> input) noexcept;

// The concrete implementations are private to the library. The private
// method and both destructor entries precede the public method slots.
class Operation {
    virtual int reserved() const noexcept { return -1; }
public:
    virtual ~Operation() = default;
    virtual int evaluate(int x) const noexcept = 0;
    virtual void shift(int amount) = 0;
    virtual int twice(int x) const noexcept { return 2 * evaluate(x); }
};
CPP_API Operation *make_operation(bool multiply);
CPP_API void free_operation(Operation *op) noexcept;
#endif

enum class shape { circle = 1, square = 4 };
enum unit { mm, cm };

/** Overloads get a suffix from their parameter types. */
CPP_API int add(int a, int b) noexcept;
CPP_API double add(double a, double b) noexcept;
/** References are passed as pointers. */
CPP_API point translate(point p, const point &by) noexcept;
CPP_API int sides(shape s) noexcept;
/** May throw, so it is bound as `extern "C-unwind"`. */
CPP_API int checked_div(int a, int b);
CPP_API extern int counter;

class CPP_API Registry {
public:
    Registry();
    static int count() noexcept;
    static int total;
    int value() const;

private:
    static int secret() noexcept;
    int v;
};

/** A class with constructors, methods and a destructor: Rust gets an RAII
 * wrapper that allocates, constructs and destroys it. */
class CPP_API Counter {
public:
    Counter();
    explicit Counter(int start);
    Counter(const Counter &) = delete;
    ~Counter();
    int get() const noexcept;
    void add(int n);
    int add(int a, int b);
    static int live() noexcept;
#if !defined(_WIN32) && (defined(__x86_64__) || defined(__aarch64__))
    virtual int doubled() const noexcept { return *value * 2; }
    virtual void set(int n) noexcept { *value = n; }
#endif

private:
    int *value;
};

/** Not trivially copyable: only usable behind pointers. */
class CPP_API Name {
public:
    ~Name();
    const char *s;
};
CPP_API int name_len(const Name &n) noexcept;
CPP_API Name make_name();

namespace detail {
CPP_API int version() noexcept;
}

}  // namespace geo

extern "C" CPP_API int cpp_plain(int x);
