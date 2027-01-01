// Requests AWS refuses, and a search that finds nothing, from Node.
import {
  CreateTableCommand, DynamoDBClient, GetItemCommand, PutItemCommand, waitUntilTableExists,
} from "@aws-sdk/client-dynamodb";

const db = new DynamoDBClient({});
const TableName = "orders";
await db.send(new CreateTableCommand({
  TableName,
  BillingMode: "PAY_PER_REQUEST",
  KeySchema: [{ AttributeName: "id", KeyType: "HASH" }],
  AttributeDefinitions: [{ AttributeName: "id", AttributeType: "S" }],
}));
await waitUntilTableExists({ client: db, maxWaitTime: 10, minDelay: 1, maxDelay: 1 }, { TableName });
const wrong = () => db.send(new PutItemCommand({ TableName, Item: { orderId: { S: "1" } } }));

const cases = {
  thrown: wrong,
  // All that is printed is what the error says: neither its name nor the request's id.
  async message_only() {
    try {
      await wrong();
    } catch (error) {
      console.error(`Could not save: ${error.message}`);
      process.exit(1);
    }
  },
  async not_there() {
    await db.send(new PutItemCommand({ TableName, Item: { id: { S: "user#1" }, total: { N: "5" } } }));
    const { Item } = await db.send(new GetItemCommand({ TableName, Key: { id: { S: "USER#1" } } }));
    console.log(Item.total.N);
  },
};
await cases[process.argv[2]]();
