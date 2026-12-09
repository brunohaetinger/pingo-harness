Using sales.csv, create summary.json with this exact structure:

{"regions": {"<region>": {"units": <int>, "revenue": <float>}}, "top_product": "<product>"}

- units is the sum of units per region; revenue is the sum of units * unit_price per region, rounded to 2 decimals.
- top_product is the product with the highest total revenue across all regions.
- Skip rows whose units value is empty or not an integer.
