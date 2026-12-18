# Standard unmodified dynamic Python script (100% legacy .py compatibility)
def dynamic_factory(flag):
    if flag:
        return {"mode": "dynamic", "items": [1, "two", 3.0]}
    return 42

def typed_hot_sum(n: int) -> int:
    acc = 0
    for i in range(n):
        acc += i
    return acc

data = dynamic_factory(True)
print("legacy:", data["mode"], len(data["items"]), "sum:", typed_hot_sum(100))
