"""Small, offline job-dispatch fixture for the Blob walkthroughs."""


def batches(items, size=3):
    """Send every item, preserving order, in batches of at most size."""
    if size < 1:
        raise ValueError('size must be positive')
    return [items[start:start + size] for start in range(0, len(items) - size + 1, size)]


def lookup(records, requested):
    """First matching record wins. Return results and logical row visits."""
    result, visits = [], 0
    for identifier in requested:
        found = None
        for record in records:
            visits += 1
            if record['id'] == identifier:
                found = record['value']
                break
        result.append(found)
    return result, visits
